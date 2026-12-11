//! Launch at login through `SMAppService.mainAppService`. Only works from
//! the packaged `.app` bundle; elsewhere the error is reported, not hidden.

use objc2_service_management::{SMAppService, SMAppServiceStatus};

/// Whether the app is registered as a login item.
pub fn enabled() -> bool {
    // SAFETY: class method returning the shared service for this bundle.
    let service = unsafe { SMAppService::mainAppService() };
    // SAFETY: plain property read.
    let status = unsafe { service.status() };
    status == SMAppServiceStatus::Enabled
}

/// Registers or unregisters the app as a login item.
pub fn set_enabled(enable: bool) -> Result<(), String> {
    // SAFETY: as above.
    let service = unsafe { SMAppService::mainAppService() };
    // SAFETY: documented ServiceManagement calls on the main app service.
    let result = unsafe { if enable { service.registerAndReturnError() } else { service.unregisterAndReturnError() } };
    result.map_err(|e| e.localizedDescription().to_string())
}
