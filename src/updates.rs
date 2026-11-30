//! Self-update from GitHub releases, through fastframe-update.
//!
//! The crate checks for a newer release, refuses package-managed copies,
//! downloads and verifies the update against the publisher signature, and
//! hands it to a helper that installs it and rolls back if it does not start.
//! BlazeFast keeps its names, its key, its proxy and its interface.

pub use fastframe_update::{
    CHECK_INTERVAL, DownloadState, Installation, Kind, Prepared, Release, Source, Unsupported,
    Updater,
};
use fastframe_update::{MacConfig, Prereleases, ReqwestTransport, UpdateConfig};

/// BlazeFast's releases.
pub const CONFIG: UpdateConfig = UpdateConfig {
    macos: MacConfig {
        bundle_ids: &["io.github.siddnikh.blazefast"],
        executable_names: &[],
        legacy_bundle_names: &[],
    },
    // This fork's own key; upstream ZapFast's keys are not trusted.
    publisher_key: Some(include_str!("../assets/update-public-key.hex")),
    // Development builds carry a pre-release version (`0.21.4-dev.12`) and
    // move to newer ones; a stable build is never offered a pre-release.
    prereleases: Prereleases::WhenRunningPrerelease,
    ..UpdateConfig::new(
        "siddnikh/blazefast",
        "BlazeFast",
        "blazefast",
        env!("CARGO_PKG_VERSION"),
    )
};

/// An updater on the proxy-aware reqwest client.
pub fn updater() -> anyhow::Result<Updater> {
    crate::proxy::https_ready();
    let mut builder = reqwest::blocking::Client::builder();
    if let Some(proxy) = crate::proxy::reqwest_proxy() {
        builder = builder.proxy(proxy);
    }
    Ok(Updater::new(CONFIG, ReqwestTransport::new(builder)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn update_config_is_valid() {
        CONFIG.validate().unwrap();
        assert_eq!(CONFIG.current_version, env!("CARGO_PKG_VERSION"));
        assert_eq!(CONFIG.slug, "blazefast");
        assert_eq!(CONFIG.prereleases, Prereleases::WhenRunningPrerelease);
        assert!(CONFIG.additional_publisher_keys.is_empty());
    }

    #[test]
    fn the_updater_starts_on_github() {
        assert!(updater().unwrap().source().is_github());
    }
}
