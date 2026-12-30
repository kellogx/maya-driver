use hidapi::{HidApi, HidDevice};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, RwLock};
use std::thread::sleep;
use std::time::Duration;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DpiStage {
    pub stage: usize,
    pub x: u16,
    pub y: u16,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MouseStatus {
    pub device_name: String,
    pub is_wired: bool,
    pub usb_vid_pid: String,
    pub mouse_fw_version: String,
    pub dongle_fw_version: String,
    pub app_version: String,
    pub profile_id: u8,
    pub battery_pct: u8,
    pub is_charging: bool,
    pub polling_rate_hz: u16,
    pub active_dpi_stage: u8,
    pub dpi_stages: Vec<DpiStage>,
    pub debounce_ms: u8,
    pub sleep_sec: u16,
    pub lod_mm: f32,
    pub motion_sync: bool,
    pub angle_snap: bool,
    pub ripple_control: bool,
}

struct CachedDevice {
    dev: HidDevice,
    name: String,
    vid: u16,
    pid: u16,
    is_wired: bool,
}

pub struct MayaXDriver {
    api: HidApi,
    active_dev: Option<CachedDevice>,
    cached_status: Option<MouseStatus>,
    shared_cache: Arc<RwLock<Option<MouseStatus>>>,
}

impl MayaXDriver {
    pub fn new() -> Result<Self, String> {
        let api = HidApi::new().map_err(|e| format!("HID API init error: {e}"))?;
        Ok(Self {
            api,
            active_dev: None,
            cached_status: None,
            shared_cache: Arc::new(RwLock::new(None)),
        })
    }

    pub fn shared_cache(&self) -> Arc<RwLock<Option<MouseStatus>>> {
        self.shared_cache.clone()
    }

    fn update_cache(&mut self, status: MouseStatus) {
        self.cached_status = Some(status.clone());
        if let Ok(mut guard) = self.shared_cache.write() {
            *guard = Some(status);
        }
    }

    pub fn clear_cache(&mut self) {
        self.cached_status = None;
        if let Ok(mut guard) = self.shared_cache.write() {
            *guard = None;
        }
    }

    fn current_profile_id(&self) -> u8 {
        self.cached_status.as_ref().map(|s| s.profile_id).unwrap_or(1)
    }

    /// Refreshes USB HID enumeration and checks whether the active transport changed
    /// (e.g. switched between 8K Wireless Dongle and Direct USB-C Wired, or unplugged).
    /// Returns `Ok(true)` if the device was newly opened or switched transport.
    fn ensure_device(&mut self, force_reopen: bool) -> Result<bool, String> {
        self.api.refresh_devices().ok();

        let candidates: Vec<_> = self
            .api
            .device_list()
            .filter(|d| {
                (d.vendor_id() == 0x373e || d.vendor_id() == 0x37b0)
                    && d.interface_number() == 2
            })
            .collect();

        if candidates.is_empty() {
            self.active_dev = None;
            self.clear_cache();
            return Err("Maya X mouse not found. Please check USB-C cable or 8K wireless dongle.".into());
        }

        // Prioritize wired USB-C device (0x001c / 0x0044) whenever plugged in
        let chosen = candidates
            .iter()
            .find(|d| d.product_id() == 0x001c || d.product_id() == 0x0044)
            .or_else(|| {
                candidates
                    .iter()
                    .find(|d| d.product_id() == 0x001e || d.product_id() == 0x0048)
            })
            .or_else(|| candidates.first())
            .unwrap();

        let vid = chosen.vendor_id();
        let pid = chosen.product_id();
        let is_wired = pid == 0x001c || pid == 0x0044;

        // Reuse existing open handle if the exact same transport PID is still active
        if !force_reopen {
            if let Some(ref current) = self.active_dev {
                if current.pid == pid {
                    return Ok(false);
                }
            }
        }

        let name = chosen
            .product_string()
            .unwrap_or(if is_wired {
                "Maya X (Wired)"
            } else {
                "Maya X (8K Wireless)"
            })
            .to_string();

        let dev = chosen
            .open_device(&self.api)
            .map_err(|e| {
                self.active_dev = None;
                self.clear_cache();
                format!("Failed to open HID device: {e}")
            })?;

        self.active_dev = Some(CachedDevice {
            dev,
            name,
            vid,
            pid,
            is_wired,
        });
        Ok(true)
    }

    fn query_feature(&mut self, cmd: &[u8]) -> Option<[u8; 64]> {
        if self.active_dev.is_none() && self.ensure_device(false).is_err() {
            return None;
        }

        let mut out = [0u8; 65];
        out[0] = 0x00; // Report ID 0
        out[1..1 + cmd.len()].copy_from_slice(cmd);

        const BACKOFF_MS: [u64; 6] = [8, 12, 16, 20, 25, 30];

        for attempt in 0..2 {
            let send_ok = self
                .active_dev
                .as_ref()
                .map(|c| c.dev.send_feature_report(&out).is_ok())
                .unwrap_or(false);

            if !send_ok {
                // Handle invalidated (e.g. switched between wired/wireless or unplugged); reopen once
                if attempt == 0 && self.ensure_device(true).is_ok() {
                    if !self
                        .active_dev
                        .as_ref()
                        .map(|c| c.dev.send_feature_report(&out).is_ok())
                        .unwrap_or(false)
                    {
                        self.active_dev = None;
                        return None;
                    }
                } else {
                    self.active_dev = None;
                    return None;
                }
            }

            for &delay in &BACKOFF_MS {
                sleep(Duration::from_millis(delay));
                let mut in_buf = [0u8; 65];
                in_buf[0] = 0x00;
                let read_ok = self
                    .active_dev
                    .as_ref()
                    .map(|c| c.dev.get_feature_report(&mut in_buf).is_ok())
                    .unwrap_or(false);
                // Verify report header (0xa1) AND that echoed command bytes match the sent request
                if read_ok && in_buf[1] == 0xa1 && in_buf[5] == cmd[4] && in_buf[6] == cmd[5] {
                    let mut payload = [0u8; 64];
                    payload.copy_from_slice(&in_buf[1..65]);
                    return Some(payload);
                }
            }
            sleep(Duration::from_millis(12));
        }
        None
    }

    pub fn read_status(&mut self) -> Result<MouseStatus, String> {
        self.read_full_status()
    }

    pub fn read_full_status(&mut self) -> Result<MouseStatus, String> {
        self.ensure_device(false)?;
        let (device_name, is_wired, usb_vid_pid) = {
            let c = self.active_dev.as_ref().unwrap();
            (
                c.name.clone(),
                c.is_wired,
                format!("0x{:04X}:0x{:04X}", c.vid, c.pid),
            )
        };

        // 0. Firmware Versions (Mouse MCU & 8K Receiver)
        let mut mfw_cmd = [0u8; 64];
        mfw_cmd[2] = 2;
        mfw_cmd[3] = 16;
        mfw_cmd[5] = 129;
        let mouse_fw_version = match self.query_feature(&mfw_cmd) {
            Some(res) => format!("v{}.{}.{}.{}", res[6], res[7], res[8], res[9]),
            None => "v1.0.0.0".to_string(),
        };

        let dongle_fw_version = if is_wired {
            "N/A (Direct USB-C)".to_string()
        } else {
            let mut dfw_cmd = [0u8; 64];
            dfw_cmd[2] = 0;
            dfw_cmd[3] = 16;
            dfw_cmd[5] = 129;
            match self.query_feature(&dfw_cmd) {
                Some(res) => format!("v{}.{}.{}.{}", res[6], res[7], res[8], res[9]),
                None => "v1.0.0.0".to_string(),
            }
        };

        // 1. Profile ID
        let mut prof_cmd = [0u8; 64];
        prof_cmd[2] = 2;
        prof_cmd[3] = 1;
        prof_cmd[5] = 133;
        let profile_id = self
            .query_feature(&prof_cmd)
            .map(|r| r[6])
            .unwrap_or(1);

        // 2. Battery
        let mut bat_cmd = [0u8; 64];
        bat_cmd[2] = 2;
        bat_cmd[3] = 2;
        bat_cmd[5] = 131;
        let (mut is_charging, battery_pct) = match self.query_feature(&bat_cmd) {
            Some(res) => (res[6] != 0, res[7]),
            None => {
                self.clear_cache();
                return Err("Failed to query battery from mouse".into());
            }
        };
        if !is_wired && battery_pct == 0 && !is_charging {
            self.clear_cache();
            return Err("Mouse is powered off or asleep".into());
        }
        if is_wired && battery_pct < 100 {
            is_charging = true;
        }

        // 3. Polling Rate (differs between wired and wireless 8K)
        let mut pr_cmd = [0u8; 64];
        pr_cmd[2] = 2;
        pr_cmd[3] = 2;
        pr_cmd[4] = 1;
        pr_cmd[5] = 128;
        pr_cmd[6] = profile_id;
        let polling_rate_hz = match self.query_feature(&pr_cmd) {
            Some(res) => {
                let code = res[7];
                if is_wired {
                    match code {
                        8 => 125,
                        4 => 250,
                        2 => 500,
                        1 => 1000,
                        32 => 2000,
                        64 => 4000,
                        128 => 8000,
                        _ => 1000,
                    }
                } else {
                    match code {
                        1 => 125,
                        2 => 250,
                        4 => 500,
                        8 => 1000,
                        16 => 2000,
                        32 => 4000,
                        64 => 8000,
                        _ => 1000,
                    }
                }
            }
            None => 1000,
        };

        // 4. Active DPI Stage (0-indexed)
        let mut act_cmd = [0u8; 64];
        act_cmd[2] = 2;
        act_cmd[3] = 2;
        act_cmd[4] = 1;
        act_cmd[5] = 130;
        act_cmd[6] = profile_id;
        let active_dpi_stage = self
            .query_feature(&act_cmd)
            .map(|r| r[7])
            .unwrap_or(0);

        // 5. DPI Stages
        let mut dpi_cmd = [0u8; 64];
        dpi_cmd[2] = 2;
        dpi_cmd[3] = 10;
        dpi_cmd[4] = 1;
        dpi_cmd[5] = 129;
        dpi_cmd[6] = profile_id;
        dpi_cmd[7] = 6;
        let mut dpi_stages = Vec::new();
        if let Some(res) = self.query_feature(&dpi_cmd) {
            let count = res[7] as usize;
            for i in 0..count {
                let off = 8 + i * 4;
                let dpi_x = ((res[off] as u16) << 8) | (res[off + 1] as u16);
                let dpi_y = ((res[off + 2] as u16) << 8) | (res[off + 3] as u16);
                dpi_stages.push(DpiStage {
                    stage: i + 1,
                    x: dpi_x,
                    y: dpi_y,
                });
            }
        }

        // 6. Debounce
        let mut deb_cmd = [0u8; 64];
        deb_cmd[2] = 2;
        deb_cmd[3] = 2;
        deb_cmd[5] = 136;
        deb_cmd[6] = profile_id;
        let debounce_ms = self
            .query_feature(&deb_cmd)
            .map(|r| r[7])
            .unwrap_or(0);

        // 7. Sleep
        let mut slp_cmd = [0u8; 64];
        slp_cmd[2] = 2;
        slp_cmd[3] = 3;
        slp_cmd[5] = 135;
        slp_cmd[6] = profile_id;
        let sleep_sec = match self.query_feature(&slp_cmd) {
            Some(res) => ((res[7] as u16) << 8) | (res[8] as u16),
            None => 60,
        };

        // 8. LOD
        let mut lod_cmd = [0u8; 64];
        lod_cmd[2] = 2;
        lod_cmd[3] = 2;
        lod_cmd[4] = 1;
        lod_cmd[5] = 136;
        lod_cmd[6] = profile_id;
        let lod_mm = match self.query_feature(&lod_cmd) {
            Some(res) => {
                let raw = res[7];
                if raw >= 128 {
                    (raw - 128) as f32 / 10.0
                } else if raw == 1 {
                    1.0
                } else if raw == 2 {
                    2.0
                } else {
                    ((raw >> 4) * 10 + (raw & 15)) as f32 / 10.0
                }
            }
            None => 1.0,
        };

        // 9. Motion Sync
        let mut ms_cmd = [0u8; 64];
        ms_cmd[2] = 2;
        ms_cmd[3] = 2;
        ms_cmd[4] = 1;
        ms_cmd[5] = 137;
        ms_cmd[6] = profile_id;
        let motion_sync = self
            .query_feature(&ms_cmd)
            .map(|r| r[7] == 1)
            .unwrap_or(false);

        // 10. Angle Snapping
        let mut snap_cmd = [0u8; 64];
        snap_cmd[2] = 2;
        snap_cmd[3] = 2;
        snap_cmd[4] = 1;
        snap_cmd[5] = 132;
        snap_cmd[6] = profile_id;
        let angle_snap = self
            .query_feature(&snap_cmd)
            .map(|r| r[7] == 1)
            .unwrap_or(false);

        // 11. Ripple Control
        let mut rip_cmd = [0u8; 64];
        rip_cmd[2] = 2;
        rip_cmd[3] = 2;
        rip_cmd[4] = 1;
        rip_cmd[5] = 138;
        rip_cmd[6] = profile_id;
        let ripple_control = self
            .query_feature(&rip_cmd)
            .map(|r| r[7] == 1)
            .unwrap_or(false);
        if dpi_stages.is_empty() {
            self.clear_cache();
            return Err("Mouse is in sleep mode or not responding to feature queries".into());
        }

        let status = MouseStatus {
            device_name,
            is_wired,
            usb_vid_pid,
            mouse_fw_version,
            dongle_fw_version,
            app_version: format!("v{}", env!("CARGO_PKG_VERSION")),
            profile_id,
            battery_pct,
            is_charging,
            polling_rate_hz,
            active_dpi_stage,
            dpi_stages,
            debounce_ms,
            sleep_sec,
            lod_mm,
            motion_sync,
            angle_snap,
            ripple_control,
        };

        self.update_cache(status.clone());
        Ok(status)
    }

    pub fn poll_battery_and_stage(&mut self) -> Result<MouseStatus, String> {
        let transport_changed = self.ensure_device(false)?;
        let (device_name, is_wired) = {
            let c = self.active_dev.as_ref().unwrap();
            (c.name.clone(), c.is_wired)
        };

        let needs_full = transport_changed
            || match &self.cached_status {
                Some(s) => s.dpi_stages.is_empty() || s.is_wired != is_wired,
                None => true,
            };

        if needs_full {
            return self.read_full_status();
        }

        // Query 1: Battery & Charging state
        let mut bat_cmd = [0u8; 64];
        bat_cmd[2] = 2;
        bat_cmd[3] = 2;
        bat_cmd[5] = 131;
        let (mut is_charging, battery_pct) = match self.query_feature(&bat_cmd) {
            Some(res) => (res[6] != 0, res[7]),
            None => {
                self.clear_cache();
                return Err("Failed to query battery status".into());
            }
        };

        if !is_wired && battery_pct == 0 && !is_charging {
            self.clear_cache();
            return Err("Mouse is powered off or asleep".into());
        }
        if is_wired && battery_pct < 100 {
            is_charging = true;
        }

        // Query 2: Active DPI Stage
        let profile_id = self.current_profile_id();
        let mut act_cmd = [0u8; 64];
        act_cmd[2] = 2;
        act_cmd[3] = 2;
        act_cmd[4] = 1;
        act_cmd[5] = 130;
        act_cmd[6] = profile_id;
        let active_dpi_stage = self
            .query_feature(&act_cmd)
            .map(|r| r[7])
            .unwrap_or_else(|| self.cached_status.as_ref().map(|s| s.active_dpi_stage).unwrap_or(0));

        if let Some(mut cached) = self.cached_status.clone() {
            cached.device_name = device_name;
            cached.is_wired = is_wired;
            cached.battery_pct = battery_pct;
            cached.is_charging = is_charging;
            cached.active_dpi_stage = active_dpi_stage;
            self.update_cache(cached.clone());
            Ok(cached)
        } else {
            self.read_full_status()
        }
    }

    pub fn set_active_dpi(&mut self, stage_idx: u8) -> Result<MouseStatus, String> {
        self.ensure_device(false)?;
        let mut cmd = [0u8; 64];
        cmd[2] = 2;
        cmd[3] = 2;
        cmd[4] = 1;
        cmd[5] = 2;
        cmd[6] = self.current_profile_id();
        cmd[7] = stage_idx;
        self.query_feature(&cmd)
            .ok_or("Failed to set active DPI stage")?;

        if let Some(mut cached) = self.cached_status.clone() {
            cached.active_dpi_stage = stage_idx;
            self.update_cache(cached.clone());
            Ok(cached)
        } else {
            self.read_full_status()
        }
    }

    pub fn set_polling_rate(&mut self, hz: u16) -> Result<MouseStatus, String> {
        self.ensure_device(false)?;
        let is_wired = self.active_dev.as_ref().map(|c| c.is_wired).unwrap_or(false);
        let code: u8 = if is_wired {
            match hz {
                125 => 8,
                250 => 4,
                500 => 2,
                1000 => 1,
                2000 => 32,
                4000 => 64,
                8000 => 128,
                _ => return Err(format!("Unsupported wired polling rate: {hz} Hz")),
            }
        } else {
            match hz {
                125 => 1,
                250 => 2,
                500 => 4,
                1000 => 8,
                2000 => 16,
                4000 => 32,
                8000 => 64,
                _ => return Err(format!("Unsupported wireless polling rate: {hz} Hz")),
            }
        };

        let mut cmd = [0u8; 64];
        cmd[2] = 2;
        cmd[3] = 2;
        cmd[4] = 1;
        cmd[5] = 0;
        cmd[6] = self.current_profile_id();
        cmd[7] = code;
        self.query_feature(&cmd)
            .ok_or("Failed to set polling rate")?;

        if let Some(mut cached) = self.cached_status.clone() {
            cached.polling_rate_hz = hz;
            self.update_cache(cached.clone());
            Ok(cached)
        } else {
            self.read_full_status()
        }
    }

    pub fn set_debounce(&mut self, ms: u8) -> Result<MouseStatus, String> {
        self.ensure_device(false)?;
        let mut cmd = [0u8; 64];
        cmd[2] = 2;
        cmd[3] = 2;
        cmd[5] = 8;
        cmd[6] = self.current_profile_id();
        cmd[7] = ms;
        self.query_feature(&cmd)
            .ok_or("Failed to set debounce time")?;

        if let Some(mut cached) = self.cached_status.clone() {
            cached.debounce_ms = ms;
            self.update_cache(cached.clone());
            Ok(cached)
        } else {
            self.read_full_status()
        }
    }

    pub fn set_lod(&mut self, lod_mm: f32) -> Result<MouseStatus, String> {
        let raw: u8 = if lod_mm < 1.0 {
            ((lod_mm * 10.0) as u8) | 128
        } else if (lod_mm - 1.0).abs() < 0.1 {
            1
        } else if (lod_mm - 2.0).abs() < 0.1 {
            2
        } else {
            return Err("Supported LOD values are: 0.7, 1.0, 2.0".into());
        };

        self.ensure_device(false)?;
        let mut cmd = [0u8; 64];
        cmd[2] = 2;
        cmd[3] = 2;
        cmd[4] = 1;
        cmd[5] = 8;
        cmd[6] = self.current_profile_id();
        cmd[7] = raw;
        self.query_feature(&cmd)
            .ok_or("Failed to set Lift-Off Distance")?;

        if let Some(mut cached) = self.cached_status.clone() {
            cached.lod_mm = lod_mm;
            self.update_cache(cached.clone());
            Ok(cached)
        } else {
            self.read_full_status()
        }
    }

    pub fn set_sleep_sec(&mut self, sec: u16) -> Result<MouseStatus, String> {
        self.ensure_device(false)?;
        let mut cmd = [0u8; 64];
        cmd[2] = 2;
        cmd[3] = 3;
        cmd[5] = 7;
        cmd[6] = self.current_profile_id();
        cmd[7] = (sec >> 8) as u8;
        cmd[8] = (sec & 0xff) as u8;
        self.query_feature(&cmd)
            .ok_or("Failed to set sleep timer")?;

        if let Some(mut cached) = self.cached_status.clone() {
            cached.sleep_sec = sec;
            self.update_cache(cached.clone());
            Ok(cached)
        } else {
            self.read_full_status()
        }
    }

    pub fn set_motion_sync(&mut self, enabled: bool) -> Result<MouseStatus, String> {
        self.ensure_device(false)?;
        let mut cmd = [0u8; 64];
        cmd[2] = 2;
        cmd[3] = 2;
        cmd[4] = 1;
        cmd[5] = 9;
        cmd[6] = self.current_profile_id();
        cmd[7] = if enabled { 1 } else { 0 };
        self.query_feature(&cmd)
            .ok_or("Failed to set Motion Sync")?;

        if let Some(mut cached) = self.cached_status.clone() {
            cached.motion_sync = enabled;
            self.update_cache(cached.clone());
            Ok(cached)
        } else {
            self.read_full_status()
        }
    }

    pub fn set_angle_snap(&mut self, enabled: bool) -> Result<MouseStatus, String> {
        self.ensure_device(false)?;
        let mut cmd = [0u8; 64];
        cmd[2] = 2;
        cmd[3] = 2;
        cmd[4] = 1;
        cmd[5] = 4;
        cmd[6] = self.current_profile_id();
        cmd[7] = if enabled { 1 } else { 0 };
        self.query_feature(&cmd)
            .ok_or("Failed to set Angle Snapping")?;

        if let Some(mut cached) = self.cached_status.clone() {
            cached.angle_snap = enabled;
            self.update_cache(cached.clone());
            Ok(cached)
        } else {
            self.read_full_status()
        }
    }

    pub fn set_ripple_control(&mut self, enabled: bool) -> Result<MouseStatus, String> {
        self.ensure_device(false)?;
        let mut cmd = [0u8; 64];
        cmd[2] = 2;
        cmd[3] = 2;
        cmd[4] = 1;
        cmd[5] = 10;
        cmd[6] = self.current_profile_id();
        cmd[7] = if enabled { 1 } else { 0 };
        self.query_feature(&cmd)
            .ok_or("Failed to set Ripple Control")?;

        if let Some(mut cached) = self.cached_status.clone() {
            cached.ripple_control = enabled;
            self.update_cache(cached.clone());
            Ok(cached)
        } else {
            self.read_full_status()
        }
    }
}
