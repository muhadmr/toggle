use crate::network;
use crate::process;
use crate::service;
use crate::toggle::ToggleTarget;

pub fn create_target(kind: &str, target: &str) -> Result<Box<dyn ToggleTarget>, String> {
    match kind {
        "service" => Ok(Box::new(service::WindowsService::new(target))),
        "process" => Ok(Box::new(process::WindowsProcess::new(target))),
        "network" => Ok(Box::new(network::NetworkAdapter::new(target))),
        _ => Err(format!("unknown toggle kind: {kind}")),
    }
}

pub fn available_kinds() -> &'static [&'static str] {
    &["service", "process", "network"]
}
