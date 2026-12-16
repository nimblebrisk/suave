// SPDX-License-Identifier: GPL-3.0-or-later
//! suave-power-helper: switches the CPU between full speed and its normal setting.
//!
//! Suave Settings runs this through pkexec (polkit) on computers where
//! power-profiles-daemon has no Performance mode. It runs as root, so it does as little
//! as possible: it takes one fixed word, reads and writes only the cpufreq files in
//! /sys, and keeps what it changed in /run (root-only, cleared at boot).
//!
//!   suave-power-helper performance   every CPU at full speed
//!   suave-power-helper default       put back what was there before
//!   suave-power-helper charge-limit 50..100
//!                                    stop charging the battery at that level

use std::fs;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const CPUFREQ: &str = "/sys/devices/system/cpu/cpufreq";
const POWER_SUPPLY: &str = "/sys/class/power_supply";
const STATE_DIR: &str = "/run/suave-power-helper";
const SAVED: &str = "/run/suave-power-helper/saved";
const GOVERNOR: &str = "scaling_governor";
const GOVERNORS: &str = "scaling_available_governors";
const EPP: &str = "energy_performance_preference";
const EPPS: &str = "energy_performance_available_preferences";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["performance"] => performance(),
        ["default"] => default(),
        ["charge-limit", percent] => charge_limit(percent),
        _ => Err("usage: suave-power-helper performance|default|charge-limit PERCENT".into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("suave-power-helper: {e}");
            ExitCode::FAILURE
        }
    }
}

/// The CPU frequency policies: /sys/devices/system/cpu/cpufreq/policyN.
fn policies() -> Vec<PathBuf> {
    let mut list: Vec<PathBuf> = fs::read_dir(CPUFREQ)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| {
            let name = e.file_name();
            let name = name.to_string_lossy();
            name.strip_prefix("policy").is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        })
        .map(|e| e.path())
        .collect();
    list.sort();
    list
}

fn read(path: &Path) -> Option<String> {
    fs::read_to_string(path).ok().map(|s| s.trim().to_string())
}

/// Writes `value` to `policy/file`, but only if `policy/choices` lists it.
fn set(policy: &Path, file: &str, choices: &str, value: &str) -> bool {
    let allowed = read(&policy.join(choices)).is_some_and(|c| c.split_whitespace().any(|v| v == value));
    allowed && fs::write(policy.join(file), value).is_ok()
}

fn performance() -> Result<(), String> {
    let policies = policies();
    if policies.is_empty() {
        return Err("this computer doesn't let the system change the CPU speed".into());
    }
    // Remember the normal setting, unless it was already saved (asked twice in a row).
    if !Path::new(SAVED).exists() {
        let mut saved = String::new();
        for p in &policies {
            let name = p.file_name().unwrap_or_default().to_string_lossy();
            let governor = read(&p.join(GOVERNOR)).unwrap_or_default();
            let epp = read(&p.join(EPP)).unwrap_or_default();
            saved.push_str(&format!("{name} {governor} {epp}\n"));
        }
        save(&saved).map_err(|e| format!("couldn't save the current setting: {e}"))?;
    }
    let mut changed = 0;
    for p in &policies {
        if set(p, GOVERNOR, GOVERNORS, "performance") {
            changed += 1;
        }
        // With intel_pstate the performance governor already implies this, and the
        // kernel refuses the write; elsewhere it asks the CPU itself to favor speed.
        set(p, EPP, EPPS, "performance");
    }
    if changed == 0 {
        return Err("the CPU driver has no performance setting".into());
    }
    Ok(())
}

fn default() -> Result<(), String> {
    let policies = policies();
    match fs::read_to_string(SAVED) {
        Ok(saved) => {
            for line in saved.lines() {
                let mut parts = line.split_whitespace();
                let (Some(name), Some(governor)) = (parts.next(), parts.next()) else { continue };
                let Some(p) = policies.iter().find(|p| p.file_name().is_some_and(|n| n == name)) else { continue };
                set(p, GOVERNOR, GOVERNORS, governor);
                if let Some(epp) = parts.next() {
                    set(p, EPP, EPPS, epp);
                }
            }
            let _ = fs::remove_file(SAVED);
        }
        // Nothing saved (e.g. full speed was set before a reboot cleared /run): use the
        // kernel's usual governor instead.
        Err(_) => {
            for p in &policies {
                if read(&p.join(GOVERNOR)).as_deref() == Some("performance") {
                    let _ = set(p, GOVERNOR, GOVERNORS, "schedutil") || set(p, GOVERNOR, GOVERNORS, "powersave");
                    set(p, EPP, EPPS, "balance_performance");
                }
            }
        }
    }
    Ok(())
}

/// Where to stop charging, and where to start again if the hardware has that too.
fn charge_limit(percent: &str) -> Result<(), String> {
    let limit: u32 = percent.parse().ok().filter(|p| (50..=100).contains(p)).ok_or("the limit is a number from 50 to 100")?;
    let mut changed = 0;
    for entry in fs::read_dir(POWER_SUPPLY).into_iter().flatten().flatten() {
        let battery = entry.path();
        if !entry.file_name().to_string_lossy().starts_with("BAT") {
            continue;
        }
        let end = battery.join("charge_control_end_threshold");
        if !end.exists() {
            continue;
        }
        // Some laptops refuse a stop level below the start level: lower that first.
        let start = battery.join("charge_control_start_threshold");
        if start.exists() {
            let _ = fs::write(&start, limit.saturating_sub(5).to_string());
        }
        fs::write(&end, limit.to_string()).map_err(|e| format!("couldn't set the charge limit: {e}"))?;
        changed += 1;
    }
    if changed == 0 {
        return Err("this battery has no charge limit setting".into());
    }
    Ok(())
}

fn save(text: &str) -> std::io::Result<()> {
    fs::DirBuilder::new().mode(0o700).recursive(true).create(STATE_DIR)?;
    let mut f = fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(SAVED)?;
    f.write_all(text.as_bytes())
}
