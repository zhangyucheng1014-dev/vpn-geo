use std::sync::Arc;

use vpn_geo_app::ports::{
    AppPorts, GeoIpGateway, ManagerGateway, MirrorCatalogGateway, ProxyDiscoverer, SpeedGateway,
    StateStore, SystemApplyGateway,
};

use crate::ports_impl::{
    FileStateStore, HttpCatalogGateway, HttpGeoIpGateway, HttpSpeedGateway, ProxyDiscovery,
    SystemApplyClient, SystemManagerGateway, UserManagerGateway, layout::SystemLayout,
};

#[derive(Clone)]
pub struct Ports {
    pub proxy_discovery: Arc<ProxyDiscovery>,
    pub geoip: Arc<HttpGeoIpGateway>,
    pub speed: Arc<HttpSpeedGateway>,
    pub catalog: Arc<HttpCatalogGateway>,
    pub user_managers: Arc<UserManagerGateway>,
    pub system_managers: Arc<SystemManagerGateway>,
    pub system_apply: Arc<SystemApplyClient>,
    pub state: Arc<FileStateStore>,
}

impl Ports {
    pub fn real() -> Self {
        Self::with_layout(SystemLayout::real(), false)
    }

    pub fn rooted(layout: SystemLayout) -> Self {
        Self::with_layout(layout, true)
    }

    pub fn with_layout(layout: SystemLayout, force_direct_system: bool) -> Self {
        let system_apply = if force_direct_system {
            SystemApplyClient::direct(layout.clone())
        } else {
            SystemApplyClient::new(layout.clone())
        };
        Self {
            proxy_discovery: Arc::new(ProxyDiscovery::new(layout.clone())),
            geoip: Arc::new(HttpGeoIpGateway),
            speed: Arc::new(HttpSpeedGateway),
            catalog: Arc::new(HttpCatalogGateway::new(layout.clone())),
            user_managers: Arc::new(UserManagerGateway::new(layout.clone())),
            system_managers: Arc::new(SystemManagerGateway::new(layout.clone())),
            system_apply: Arc::new(system_apply),
            state: Arc::new(FileStateStore::new(layout)),
        }
    }
}

impl Default for Ports {
    fn default() -> Self {
        Self::real()
    }
}

impl AppPorts for Ports {
    fn proxy_discovery(&self) -> &dyn ProxyDiscoverer {
        self.proxy_discovery.as_ref()
    }

    fn geoip(&self) -> &dyn GeoIpGateway {
        self.geoip.as_ref()
    }

    fn speed(&self) -> &dyn SpeedGateway {
        self.speed.as_ref()
    }

    fn catalog(&self) -> &dyn MirrorCatalogGateway {
        self.catalog.as_ref()
    }

    fn user_managers(&self) -> &dyn ManagerGateway {
        self.user_managers.as_ref()
    }

    fn system_managers(&self) -> &dyn ManagerGateway {
        self.system_managers.as_ref()
    }

    fn system_apply(&self) -> &dyn SystemApplyGateway {
        self.system_apply.as_ref()
    }

    fn state(&self) -> &dyn StateStore {
        self.state.as_ref()
    }
}
