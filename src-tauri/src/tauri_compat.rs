//! Compatibility shim allowing the core Airlock MCP server to compile
//! either with the full Tauri desktop shell (`feature = "desktop"`) or as a
//! zero-GUI headless Linux/Windows server (`--no-default-features`).

#[cfg(feature = "desktop")]
pub use tauri::{AppHandle, Emitter, Manager};

#[cfg(not(feature = "desktop"))]
#[derive(Clone, Debug)]
pub struct AppHandle;

#[cfg(not(feature = "desktop"))]
#[derive(Clone, Debug)]
pub struct StubWebviewWindow;

#[cfg(not(feature = "desktop"))]
impl StubWebviewWindow {
    pub fn unminimize(&self) -> Result<(), ()> {
        Ok(())
    }
    pub fn show(&self) -> Result<(), ()> {
        Ok(())
    }
    pub fn set_focus(&self) -> Result<(), ()> {
        Ok(())
    }
}

#[cfg(not(feature = "desktop"))]
pub trait Emitter {
    fn emit<S: serde::Serialize + Clone>(&self, _event: &str, _payload: S) -> Result<(), ()> {
        Ok(())
    }
}

#[cfg(not(feature = "desktop"))]
impl Emitter for AppHandle {}

#[cfg(not(feature = "desktop"))]
pub trait Manager {
    fn get_webview_window(&self, _label: &str) -> Option<StubWebviewWindow> {
        None
    }
}

#[cfg(not(feature = "desktop"))]
impl Manager for AppHandle {}
