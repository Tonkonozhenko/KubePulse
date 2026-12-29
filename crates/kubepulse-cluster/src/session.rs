//! One connected cluster: its client, connection state, and task tree.
//! Cancelling the tree stops everything the session owns.

use std::{
    collections::{BTreeSet, HashMap},
    future::Future,
    sync::Arc,
    time::Duration,
};

use backon::{BackoffBuilder as _, ExponentialBuilder};
use k8s_openapi::apiextensions_apiserver::pkg::apis::apiextensions::v1::CustomResourceDefinition;
use kube::{
    Api, Client, Config, Resource as _,
    api::{ListParams, ObjectList},
    client::AuthError,
    config::{AuthInfo, ExecInteractiveMode, KubeConfigOptions, Kubeconfig},
    core::{Request, discovery::Scope},
    discovery::{ApiGroup, Discovery},
};
use serde::Deserialize;
use tokio::{sync::watch, time};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

use crate::{resource_watch::SessionHandle, retry};

/// Definitions read in one request, which bounds a single response.
const DEFINITION_PAGE_SIZE: u32 = 50;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConnectionState {
    Disconnected,
    Connecting,
    Authenticating,
    Connected,
    /// The connection was lost and is being retried. Data is stale.
    Degraded {
        reason: String,
    },
    Failed {
        reason: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ResourceKind {
    pub group: String,
    pub version: String,
    pub kind: String,
    pub plural: String,
    pub namespaced: bool,
    pub verbs: Vec<String>,
    pub printer_columns: Vec<PrinterColumn>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct PrinterColumn {
    pub name: String,
    pub path: String,
}

#[derive(Clone, Debug)]
pub struct SessionOptions {
    /// Limit for reaching the API server once credentials are ready.
    pub connect_timeout: Duration,
    /// Limit for a credential helper, which may be waiting on a browser login.
    pub auth_timeout: Duration,
    pub health_interval: Duration,
    pub discovery_interval: Duration,
    /// Limit for reading the served kinds, and again for reading custom
    /// resource definitions. Each can take many requests.
    pub discovery_timeout: Duration,
    pub reconnect_min_delay: Duration,
    pub reconnect_max_delay: Duration,
}

impl Default for SessionOptions {
    fn default() -> Self {
        Self {
            connect_timeout: Duration::from_secs(15),
            auth_timeout: Duration::from_secs(120),
            health_interval: Duration::from_secs(10),
            discovery_interval: Duration::from_secs(30),
            discovery_timeout: Duration::from_secs(30),
            reconnect_min_delay: Duration::from_secs(1),
            reconnect_max_delay: Duration::from_secs(60),
        }
    }
}

/// A session starts when the user connects and ends only when they disconnect
/// or the application exits.
pub struct ClusterSession {
    state: watch::Receiver<ConnectionState>,
    resources: watch::Receiver<Arc<Vec<ResourceKind>>>,
    client: watch::Receiver<Option<Client>>,
    work: watch::Sender<Vec<String>>,
    cancel: CancellationToken,
    tasks: TaskTracker,
}

/// Marks user-visible work, such as a shell or a port-forward, as running in a
/// session. Dropping it ends the mark.
pub struct WorkGuard {
    work: watch::Sender<Vec<String>>,
    label: String,
}

impl WorkGuard {
    pub(crate) fn new(work: watch::Sender<Vec<String>>, label: &str) -> Self {
        work.send_modify(|work| work.push(label.to_owned()));
        Self {
            work,
            label: label.to_owned(),
        }
    }
}

impl Drop for WorkGuard {
    fn drop(&mut self) {
        self.work.send_modify(|work| {
            if let Some(index) = work.iter().position(|label| *label == self.label) {
                work.remove(index);
            }
        });
    }
}

struct Channels {
    state: watch::Sender<ConnectionState>,
    resources: watch::Sender<Arc<Vec<ResourceKind>>>,
    client: watch::Sender<Option<Client>>,
}

impl ClusterSession {
    /// Starts connecting to `context`. Must be called inside a Tokio runtime.
    pub fn connect(context: &str, kubeconfig: Kubeconfig, options: SessionOptions) -> Self {
        let (state_tx, state) = watch::channel(ConnectionState::Connecting);
        let (resources_tx, resources) = watch::channel(Arc::new(Vec::new()));
        let (client_tx, client) = watch::channel(None);
        let channels = Channels {
            state: state_tx,
            resources: resources_tx,
            client: client_tx,
        };

        let cancel = CancellationToken::new();
        let tasks = TaskTracker::new();
        let context = context.to_owned();
        tasks.spawn(run(
            context,
            kubeconfig,
            options,
            channels,
            cancel.clone(),
            tasks.clone(),
        ));
        let (work, _) = watch::channel(Vec::new());
        Self {
            state,
            resources,
            client,
            work,
            cancel,
            tasks,
        }
    }

    pub fn state(&self) -> ConnectionState {
        self.state.borrow().clone()
    }

    pub fn subscribe_state(&self) -> watch::Receiver<ConnectionState> {
        self.state.clone()
    }

    /// Resource kinds from the latest successful discovery.
    pub fn subscribe_resources(&self) -> watch::Receiver<Arc<Vec<ResourceKind>>> {
        self.resources.clone()
    }

    pub fn client(&self) -> Option<Client> {
        self.client.borrow().clone()
    }

    /// Records running work, so the user can be warned before disconnecting.
    pub fn track_work(&self, label: &str) -> WorkGuard {
        WorkGuard::new(self.work.clone(), label)
    }

    pub fn subscribe_work(&self) -> watch::Receiver<Vec<String>> {
        self.work.subscribe()
    }

    pub fn handle(&self) -> SessionHandle {
        SessionHandle::new(
            self.client.clone(),
            self.work.clone(),
            self.cancel.clone(),
            self.tasks.clone(),
        )
    }

    /// Runs `task` in this session's tree. It stops when the session disconnects.
    pub fn spawn<F>(&self, task: impl FnOnce(CancellationToken) -> F)
    where
        F: Future<Output = ()> + Send + 'static,
    {
        let token = self.cancel.child_token();
        let future = task(token.clone());
        self.tasks.spawn(async move {
            token.run_until_cancelled(future).await;
        });
    }

    /// Stops everything the session owns and waits for it to finish.
    ///
    /// A credential helper already running keeps running until it exits, because
    /// the client library gives no handle to stop it. The session no longer
    /// waits for it and ignores its result.
    pub async fn disconnect(self) {
        self.cancel.cancel();
        self.tasks.close();
        self.tasks.wait().await;
    }
}

impl Drop for ClusterSession {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

async fn run(
    context: String,
    kubeconfig: Kubeconfig,
    options: SessionOptions,
    channels: Channels,
    cancel: CancellationToken,
    tasks: TaskTracker,
) {
    let helper =
        auth_info(&context, &kubeconfig).and_then(|auth| auth.exec.as_ref()?.command.clone());
    let established = cancel
        .run_until_cancelled(establish(
            &context,
            kubeconfig,
            helper.as_deref(),
            &options,
            &channels.state,
        ))
        .await;
    let client = match established {
        None => return,
        Some(Err(reason)) => {
            tracing::info!(%context, "connection failed");
            channels
                .state
                .send_replace(ConnectionState::Failed { reason });
            return;
        }
        Some(Ok(client)) => client,
    };

    channels.client.send_replace(Some(client.clone()));
    channels.state.send_replace(ConnectionState::Connected);
    tracing::info!(%context, "connected");

    let state = channels.state.subscribe();
    let (discovery_client, resources, token) = (client.clone(), channels.resources, cancel.clone());
    let refresh_options = options.clone();
    tasks.spawn(async move {
        token
            .run_until_cancelled(keep_resources_current(
                discovery_client,
                state,
                resources,
                refresh_options,
            ))
            .await;
    });

    cancel
        .run_until_cancelled(monitor(
            &context,
            &client,
            helper.as_deref(),
            &options,
            &channels.state,
        ))
        .await;
}

async fn establish(
    context: &str,
    mut kubeconfig: Kubeconfig,
    helper: Option<&str>,
    options: &SessionOptions,
    state: &watch::Sender<ConnectionState>,
) -> Result<Client, String> {
    state.send_replace(ConnectionState::Connecting);
    let uses_helper = auth_info(context, &kubeconfig)
        .is_some_and(|auth| auth.exec.is_some() || auth.auth_provider.is_some());
    // There is no terminal to prompt in, and helpers that inherit one lose their
    // error output.
    for exec in kubeconfig
        .auth_infos
        .iter_mut()
        .filter_map(|named| named.auth_info.as_mut()?.exec.as_mut())
    {
        exec.interactive_mode = Some(ExecInteractiveMode::Never);
    }
    let config_options = KubeConfigOptions {
        context: Some(context.to_owned()),
        ..Default::default()
    };
    let config = Config::from_custom_kubeconfig(kubeconfig, &config_options)
        .await
        .map_err(|_| "the kubeconfig entry for this cluster is not usable".to_owned())?;

    if uses_helper {
        state.send_replace(ConnectionState::Authenticating);
    }
    // Building the client runs any credential helper and blocks until it exits.
    let build = tokio::task::spawn_blocking(move || retry::client(config));
    let client = time::timeout(options.auth_timeout, build)
        .await
        .map_err(|_| "the credential helper timed out".to_owned())?
        .map_err(|_| "the credential helper stopped unexpectedly".to_owned())?
        .map_err(|error| explain(&error, helper))?;

    state.send_replace(ConnectionState::Connecting);
    time::timeout(options.connect_timeout, probe(&client, helper))
        .await
        .map_err(|_| "the API server did not respond in time".to_owned())??;
    Ok(client)
}

fn auth_info<'a>(context: &str, kubeconfig: &'a Kubeconfig) -> Option<&'a AuthInfo> {
    let user = kubeconfig
        .contexts
        .iter()
        .find(|named| named.name == context)
        .and_then(|named| named.context.as_ref()?.user.clone());
    kubeconfig
        .auth_infos
        .iter()
        .find(|named| Some(&named.name) == user.as_ref())
        .and_then(|named| named.auth_info.as_ref())
}

/// Confirms the API server answers. Being refused access to `/version` still
/// proves it is reachable, and authorization failures are normal states.
async fn probe(client: &Client, helper: Option<&str>) -> Result<(), String> {
    match client.apiserver_version().await {
        Ok(_) => Ok(()),
        Err(kube::Error::Api(status)) if matches!(status.code, 403 | 404) => Ok(()),
        Err(error) => Err(explain(&error, helper)),
    }
}

/// Turns a client error into text for logs, which never includes what a
/// credential helper printed.
pub(crate) fn describe(error: &kube::Error) -> String {
    text(error, None, false)
}

/// Turns a client error into text for the user. `helper` is the cluster's
/// credential helper command. A failed helper's error output is included, but
/// never its standard output, which carries credentials.
pub(crate) fn explain(error: &kube::Error, helper: Option<&str>) -> String {
    text(error, helper, true)
}

fn text(error: &kube::Error, helper: Option<&str>, helper_output: bool) -> String {
    match error {
        kube::Error::Api(status) => format!(
            "the API server responded {}: {}",
            status.code, status.message
        ),
        kube::Error::Auth(auth) => describe_auth(auth, helper, helper_output),
        kube::Error::Service(source) => match source.downcast_ref::<AuthError>() {
            Some(auth) => describe_auth(auth, helper, helper_output),
            None => "the API server is unreachable".to_owned(),
        },
        kube::Error::HyperError(_) => "the API server is unreachable".to_owned(),
        _ => "the request failed".to_owned(),
    }
}

/// The library's own messages can quote the helper's response or the variables
/// passed to it, so each cause is described here instead.
fn describe_auth(error: &AuthError, helper: Option<&str>, helper_output: bool) -> String {
    let helper = helper.map_or_else(
        || "the credential helper".to_owned(),
        |command| format!("the credential helper \"{command}\""),
    );
    match error {
        AuthError::AuthExecRun { out, .. } => {
            let summary = format!("{helper} failed with {}", out.status);
            let stderr = String::from_utf8_lossy(&out.stderr);
            match stderr.trim() {
                message if helper_output && !message.is_empty() => {
                    format!("{summary}\n{message}")
                }
                _ => summary,
            }
        }
        AuthError::AuthExecStart(error) => format!("{helper} could not be started: {error}"),
        AuthError::AuthExecParse(_) | AuthError::ExecPluginFailed => {
            format!("the response of {helper} could not be read")
        }
        AuthError::ReadTokenFile(error, path) => format!(
            "the token file {} could not be read: {error}",
            path.display()
        ),
        AuthError::InvalidBearerToken(_) => "the bearer token is not valid".to_owned(),
        AuthError::InvalidBasicAuth(_) => "the user name or password is not valid".to_owned(),
        _ => "authentication failed".to_owned(),
    }
}

/// Watches a connected cluster and retries with increasing delays if it stops
/// responding.
async fn monitor(
    context: &str,
    client: &Client,
    helper: Option<&str>,
    options: &SessionOptions,
    state: &watch::Sender<ConnectionState>,
) {
    loop {
        time::sleep(options.health_interval).await;
        let Err(reason) = checked_probe(client, helper, options).await else {
            continue;
        };

        tracing::info!(%context, "connection lost");
        state.send_replace(ConnectionState::Degraded { reason });
        let delays = ExponentialBuilder::default()
            .with_min_delay(options.reconnect_min_delay)
            .with_max_delay(options.reconnect_max_delay)
            .with_jitter()
            .without_max_times()
            .build();
        for delay in delays {
            time::sleep(delay).await;
            match checked_probe(client, helper, options).await {
                Ok(()) => break,
                Err(reason) => {
                    state.send_replace(ConnectionState::Degraded { reason });
                }
            }
        }
        tracing::info!(%context, "connection restored");
        state.send_replace(ConnectionState::Connected);
    }
}

async fn checked_probe(
    client: &Client,
    helper: Option<&str>,
    options: &SessionOptions,
) -> Result<(), String> {
    time::timeout(options.connect_timeout, probe(client, helper))
        .await
        .map_err(|_| "the API server did not respond in time".to_owned())?
}

/// Refreshes the served kinds on an interval, because custom resources can
/// appear at any time, and whenever the connection returns.
async fn keep_resources_current(
    client: Client,
    mut state: watch::Receiver<ConnectionState>,
    resources: watch::Sender<Arc<Vec<ResourceKind>>>,
    options: SessionOptions,
) {
    let mut ticks = time::interval(options.discovery_interval);
    ticks.set_missed_tick_behavior(time::MissedTickBehavior::Delay);
    let mut columns = PrinterColumns::default();
    loop {
        tokio::select! {
            _ = ticks.tick() => {}
            changed = state.changed() => {
                if changed.is_err() {
                    return;
                }
                if *state.borrow() != ConnectionState::Connected {
                    continue;
                }
            }
        }
        let mut kinds = match time::timeout(options.discovery_timeout, discover(&client)).await {
            Ok(Ok(kinds)) => kinds,
            // The last known kinds stay in place until a refresh succeeds.
            Ok(Err(error)) => {
                tracing::warn!(error = %describe(&error), "discovery failed");
                continue;
            }
            Err(_) => {
                tracing::warn!("discovery timed out");
                continue;
            }
        };
        // Definitions can take far longer to read than the kinds, so the kinds
        // are usable first, with the columns known so far.
        columns.attach(&mut kinds);
        publish_kinds(&resources, kinds.clone());
        let refresh = refresh_printer_columns(&client, &mut columns);
        if time::timeout(options.discovery_timeout, refresh)
            .await
            .is_err()
        {
            tracing::warn!("reading custom resource definitions timed out");
        }
        columns.attach(&mut kinds);
        publish_kinds(&resources, kinds);
    }
}

fn publish_kinds(resources: &watch::Sender<Arc<Vec<ResourceKind>>>, kinds: Vec<ResourceKind>) {
    resources.send_if_modified(|current| {
        let changed = **current != kinds;
        if changed {
            *current = Arc::new(kinds);
        }
        changed
    });
}

async fn discover(client: &Client) -> Result<Vec<ResourceKind>, kube::Error> {
    // Servers without aggregated discovery need one request per group. Some
    // answer the aggregated request with an empty list rather than an error, and
    // every real cluster serves the core group, so its absence also falls back.
    let discovery = match Discovery::new(client.clone()).run_aggregated().await {
        Ok(discovery) if discovery.has_group(ApiGroup::CORE_GROUP) => discovery,
        _ => Discovery::new(client.clone()).run().await?,
    };
    let mut kinds = BTreeSet::new();
    for group in discovery.groups() {
        for (resource, capabilities) in group.recommended_resources() {
            kinds.insert(ResourceKind {
                group: resource.group,
                version: resource.version,
                kind: resource.kind,
                plural: resource.plural,
                namespaced: capabilities.scope == Scope::Namespaced,
                verbs: capabilities.operations,
                printer_columns: Vec::new(),
            });
        }
    }
    Ok(kinds.into_iter().collect())
}

#[derive(Default)]
struct PrinterColumns {
    /// Each definition's name and resource version when `by_kind` was read.
    versions: Vec<(Option<String>, Option<String>)>,
    /// Columns by group, plural, and version.
    by_kind: HashMap<(String, String, String), Vec<PrinterColumn>>,
}

impl PrinterColumns {
    fn attach(&self, kinds: &mut [ResourceKind]) {
        for kind in kinds {
            let key = (
                kind.group.clone(),
                kind.plural.clone(),
                kind.version.clone(),
            );
            kind.printer_columns = self.by_kind.get(&key).cloned().unwrap_or_default();
        }
    }
}

/// Definitions reduced to what columns need. Schemas are most of a definition's
/// size, so these types leave them out rather than parsing them.
#[derive(Clone, Debug, Deserialize)]
struct Definition {
    spec: DefinitionSpec,
}

#[derive(Clone, Debug, Deserialize)]
struct DefinitionSpec {
    group: String,
    names: DefinitionNames,
    versions: Vec<DefinitionVersion>,
}

#[derive(Clone, Debug, Deserialize)]
struct DefinitionNames {
    plural: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DefinitionVersion {
    name: String,
    #[serde(default)]
    additional_printer_columns: Vec<DefinitionColumn>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DefinitionColumn {
    name: String,
    json_path: String,
}

/// Rereads definitions only when one has changed. Reading them can be forbidden,
/// and those kinds then simply show the default columns.
async fn refresh_printer_columns(client: &Client, columns: &mut PrinterColumns) {
    let api: Api<CustomResourceDefinition> = Api::all(client.clone());
    let Ok(list) = api.list_metadata(&ListParams::default()).await else {
        return;
    };
    let versions: Vec<_> = list
        .items
        .into_iter()
        .map(|item| (item.metadata.name, item.metadata.resource_version))
        .collect();
    if versions == columns.versions {
        return;
    }
    let Ok(definitions) = list_definitions(client).await else {
        return;
    };
    let mut by_kind = HashMap::new();
    for definition in definitions {
        let spec = definition.spec;
        for version in spec.versions {
            let declared = version
                .additional_printer_columns
                .into_iter()
                .map(|column| PrinterColumn {
                    name: column.name,
                    path: column.json_path,
                })
                .collect();
            let key = (spec.group.clone(), spec.names.plural.clone(), version.name);
            by_kind.insert(key, declared);
        }
    }
    *columns = PrinterColumns { versions, by_kind };
}

async fn list_definitions(client: &Client) -> Result<Vec<Definition>, kube::Error> {
    let request = Request::new(CustomResourceDefinition::url_path(&(), None));
    let mut params = ListParams::default().limit(DEFINITION_PAGE_SIZE);
    let mut definitions = Vec::new();
    loop {
        let page: ObjectList<Definition> = client
            .request(request.list(&params).map_err(kube::Error::BuildRequest)?)
            .await?;
        definitions.extend(page.items);
        match page.metadata.continue_ {
            Some(token) if !token.is_empty() => params = params.continue_token(&token),
            _ => return Ok(definitions),
        }
    }
}
