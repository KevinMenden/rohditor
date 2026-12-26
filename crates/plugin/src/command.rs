//! Running a command: one photo, small, with its settings in, and the settings to change out.
//!
//! Like an encoder, a command runs in one call on an instance of its own. This crate knows
//! nothing about recipes: settings are names and numbers here, and the caller checks and applies
//! the changes.

use rohditor_image::{LinearRgbImage, LinearRgbSpace};

use crate::bindings::command_types;
use crate::error::RunError;
use crate::plugin::{MAX_REPORTED_BYTES, Plugin, interrupted, truncated};
use crate::store::Limits;

/// One named parameter of a photo's edit, as a command sees it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ParameterState {
    pub name: &'static str,
    pub value: f32,
    /// What a reset gives the photo.
    pub default: f32,
    pub minimum: f32,
    pub maximum: f32,
}

/// What the camera recorded about a photo.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CaptureInfo {
    pub make: String,
    pub model: String,
    pub lens: Option<String>,
    pub iso: Option<u32>,
    /// Seconds.
    pub exposure_time: Option<f32>,
    /// The f-number.
    pub aperture: Option<f32>,
    /// Millimetres.
    pub focal_length: Option<f32>,
}

/// Everything a command knows about a photo.
#[derive(Debug, Clone, PartialEq)]
pub struct CommandPhoto {
    pub settings: Vec<ParameterState>,
    pub capture: CaptureInfo,
    /// A small, upright, scene-linear copy of the photo in the **Working space**, tightly packed.
    pub proxy: LinearRgbImage<f32>,
}

/// A new value a command asks for. The name is whatever the plugin returned.
#[derive(Debug, Clone, PartialEq)]
pub struct SettingChange {
    pub name: String,
    pub value: f32,
}

impl Plugin {
    /// Run the command `contribution` on `photo` and return the changes it asks for, unchecked.
    /// `limits` defaults to [`Limits::for_command`].
    ///
    /// `cancelled` is polled while the plugin runs. Cancelling interrupts the call and keeps the
    /// plugin enabled, and so does an `err` result, which declines this one photo
    /// ([`RunError::Refused`]). A trap, timeout or memory overrun disables the plugin.
    pub fn run_command(
        &self,
        contribution: &str,
        photo: &CommandPhoto,
        limits: Option<Limits>,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Result<Vec<SettingChange>, RunError> {
        if let Some(fault) = self.fault() {
            return Err(RunError::Disabled(fault));
        }
        let unknown = || RunError::UnknownContribution(contribution.to_owned());
        self.manifest().command(contribution).ok_or_else(unknown)?;
        let (width, height) = proxy_size(&photo.proxy)?;
        if cancelled() {
            return Err(RunError::Cancelled);
        }
        let settings: Vec<_> = photo.settings.iter().map(wit_setting).collect();
        let input = command_types::Photo {
            settings: &settings,
            capture: wit_capture(&photo.capture),
            width,
            height,
            pixels: photo.proxy.data(),
        };
        let limits = limits.unwrap_or_else(Limits::for_command);

        let result = self.call_interruptibly(cancelled, |stop| {
            let pre = self.command.as_ref().ok_or_else(unknown)?;
            let mut store = self.store(limits, stop);
            let trap = |error: wasmtime::Error| interrupted(&error, limits);
            let bindings = pre.instantiate(&mut store).map_err(trap)?;
            store.data_mut().begin_call();
            bindings
                .call_run(&mut store, contribution, input)
                .map_err(trap)?
                .map_err(|message| RunError::Refused(truncated(message, MAX_REPORTED_BYTES)))
        });
        match result {
            Ok(changes) => Ok(changes
                .into_iter()
                .map(|change| SettingChange {
                    name: change.name,
                    value: change.value,
                })
                .collect()),
            Err(RunError::Fault(fault)) => {
                self.disable(&fault);
                Err(RunError::Fault(fault))
            }
            Err(error) => Err(error),
        }
    }
}

/// The size of `proxy`, checked against what the contract promises the plugin.
fn proxy_size(proxy: &LinearRgbImage<f32>) -> Result<(u32, u32), RunError> {
    let frame = |reason: &str| RunError::Frame(reason.to_owned());
    if proxy.space() != LinearRgbSpace::Rec2020D65 {
        return Err(frame("commands look at linear Rec.2020/D65"));
    }
    let packed = proxy
        .width()
        .checked_mul(3)
        .and_then(|row| row.checked_mul(proxy.height()));
    if packed != Some(proxy.data().len()) {
        return Err(frame("the image is not tightly packed RGB"));
    }
    let side = |length: usize| u32::try_from(length).map_err(|_| frame("the image is too large"));
    Ok((side(proxy.width())?, side(proxy.height())?))
}

fn wit_setting(setting: &ParameterState) -> command_types::Setting<'_> {
    command_types::Setting {
        name: setting.name,
        value: setting.value,
        default: setting.default,
        minimum: setting.minimum,
        maximum: setting.maximum,
    }
}

fn wit_capture(capture: &CaptureInfo) -> command_types::Capture<'_> {
    command_types::Capture {
        make: &capture.make,
        model: &capture.model,
        lens: capture.lens.as_deref(),
        iso: capture.iso,
        exposure_time: capture.exposure_time,
        aperture: capture.aperture,
        focal_length: capture.focal_length,
    }
}
