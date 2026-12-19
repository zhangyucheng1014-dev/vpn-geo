use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use vpn_geo_domain::{
    config::Config,
    model::{
        ApplyReport, BenchmarkResult, DaemonState, Ecosystem, GeoIpProbe, ManagerStatus,
        MirrorCandidate, ProxyCandidate, ProxyEndpoint, SelectionResult,
    },
};

use crate::AppResult;

#[derive(Clone, Debug, Default)]
pub struct ScanOptions {
    pub direct: bool,
    pub refresh: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ManagerApplyPlan {
    pub proxied: bool,
    pub proxy: Option<ProxyEndpoint>,
    pub managers: Vec<Ecosystem>,
    pub selections: Vec<SelectionResult>,
}

impl ManagerApplyPlan {
    pub fn selection(
        &self,
        ecosystem: Ecosystem,
        target: Option<&str>,
    ) -> Option<&SelectionResult> {
        self.selections.iter().find(|selection| {
            selection.ecosystem == ecosystem && selection.target.as_deref() == target
        })
    }

    pub fn is_empty(&self) -> bool {
        self.managers.is_empty()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "kebab-case")]
pub enum SystemApplyRequest {
    Apply { plan: ManagerApplyPlan },
    Restore,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SystemApplyResponse {
    pub ok: bool,
    #[serde(default)]
    pub reports: Vec<ApplyReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

#[async_trait]
pub trait ProxyDiscoverer: Send + Sync {
    async fn discover(&self, config: &Config) -> AppResult<Vec<ProxyCandidate>>;
}

#[async_trait]
pub trait GeoIpGateway: Send + Sync {
    async fn probe(&self, config: &Config, proxy: Option<&ProxyEndpoint>) -> AppResult<GeoIpProbe>;
    async fn probe_quick(
        &self,
        config: &Config,
        proxy: Option<&ProxyEndpoint>,
    ) -> AppResult<GeoIpProbe>;
}

#[async_trait]
pub trait SpeedGateway: Send + Sync {
    async fn measure(
        &self,
        candidates: &[MirrorCandidate],
        config: &Config,
        proxy: Option<&ProxyEndpoint>,
    ) -> AppResult<Vec<BenchmarkResult>>;
}

#[async_trait]
pub trait MirrorCatalogGateway: Send + Sync {
    async fn candidates(
        &self,
        ecosystem: Ecosystem,
        config: &Config,
        proxy: Option<&ProxyEndpoint>,
        refresh: bool,
    ) -> AppResult<Vec<MirrorCandidate>>;
}

#[async_trait]
pub trait ManagerGateway: Send + Sync {
    async fn detect(&self) -> AppResult<Vec<Ecosystem>>;
    async fn status(&self) -> AppResult<Vec<ManagerStatus>>;
    async fn apply(&self, plan: &ManagerApplyPlan) -> AppResult<Vec<ApplyReport>>;
    async fn restore(&self) -> AppResult<Vec<ApplyReport>>;
}

#[async_trait]
pub trait SystemApplyGateway: Send + Sync {
    async fn apply(&self, plan: &ManagerApplyPlan) -> AppResult<Vec<ApplyReport>>;
    async fn restore(&self) -> AppResult<Vec<ApplyReport>>;
    async fn available(&self) -> bool;
}

#[async_trait]
pub trait StateStore: Send + Sync {
    async fn load(&self) -> AppResult<DaemonState>;
    async fn save(&self, state: &DaemonState) -> AppResult<()>;
    async fn lock(&self) -> AppResult<bool>;
    async fn unlock(&self);
    async fn lock_daemon(&self) -> AppResult<bool>;
    async fn unlock_daemon(&self);
}

pub trait AppPorts: Send + Sync {
    fn proxy_discovery(&self) -> &dyn ProxyDiscoverer;
    fn geoip(&self) -> &dyn GeoIpGateway;
    fn speed(&self) -> &dyn SpeedGateway;
    fn catalog(&self) -> &dyn MirrorCatalogGateway;
    fn user_managers(&self) -> &dyn ManagerGateway;
    fn system_managers(&self) -> &dyn ManagerGateway;
    fn system_apply(&self) -> &dyn SystemApplyGateway;
    fn state(&self) -> &dyn StateStore;
}
