// SPDX-License-Identifier: GPL-3.0-or-later
//! Power-related system services: logind (suspend, lid), UPower (battery, AC) and
//! power-profiles-daemon. Every function degrades gracefully when a service is missing.

use gtk::gio;
use gtk::glib::Variant;
use gtk::prelude::*;

use crate::dbus;

const LOGIND: &str = "org.freedesktop.login1";
const LOGIND_PATH: &str = "/org/freedesktop/login1";
const LOGIND_MANAGER: &str = "org.freedesktop.login1.Manager";
const UPOWER: &str = "org.freedesktop.UPower";
const UPOWER_PATH: &str = "/org/freedesktop/UPower";
const DISPLAY_DEVICE: &str = "/org/freedesktop/UPower/devices/DisplayDevice";

fn logind_call(method: &str, args: Option<&Variant>) {
    let Some(bus) = dbus::system() else { return };
    let method_name = method.to_string();
    dbus::call_async(&bus, LOGIND, LOGIND_PATH, LOGIND_MANAGER, method, args, 5000, move |r| {
        if let Err(e) = r {
            eprintln!("suave: logind {method_name} failed: {}", dbus::error_text(&e));
        }
    });
}

pub fn suspend() {
    logind_call("Suspend", Some(&(false,).to_variant()));
}

pub fn hibernate() {
    logind_call("Hibernate", Some(&(false,).to_variant()));
}

/// Restarts the computer. `done` gets logind's error, e.g. when other people are logged in
/// and polkit wants an administrator password.
pub fn reboot(done: impl FnOnce(Result<(), String>) + 'static) {
    session_action("Reboot", done);
}

/// Shuts the computer down. See [`reboot`].
pub fn power_off(done: impl FnOnce(Result<(), String>) + 'static) {
    session_action("PowerOff", done);
}

fn session_action(method: &str, done: impl FnOnce(Result<(), String>) + 'static) {
    let Some(bus) = dbus::system() else {
        return done(Err("can't reach the system bus".into()));
    };
    // `true`: let polkit ask for a password if it needs one.
    dbus::call_async(&bus, LOGIND, LOGIND_PATH, LOGIND_MANAGER, method, Some(&(true,).to_variant()), 30_000, move |r| {
        done(r.map(|_| ()).map_err(|e| dbus::error_text(&e)))
    });
}

/// logind answers "yes", "no", "challenge" or "na".
pub fn can_hibernate() -> bool {
    let Some(bus) = dbus::system() else { return false };
    dbus::call(&bus, LOGIND, LOGIND_PATH, LOGIND_MANAGER, "CanHibernate", None)
        .ok()
        .and_then(|v| v.child_value(0).get::<String>())
        .is_some_and(|s| s == "yes" || s == "challenge")
}

/// True when an external display or dock is connected (logind then ignores the lid).
pub fn docked() -> bool {
    let Some(bus) = dbus::system() else { return false };
    dbus::get(&bus, LOGIND, LOGIND_PATH, LOGIND_MANAGER, "Docked").and_then(|v| v.get::<bool>()).unwrap_or(false)
}

/// Asks logind to leave the lid switch to us. The lock lasts as long as the returned fd list
/// is alive, so if Suave exits, logind's default behaviour comes back automatically.
pub fn inhibit_lid_switch() -> Option<gio::UnixFDList> {
    inhibit("handle-lid-switch", "Custom lid-close action", "block")
}

/// Asks logind to wait (a few seconds at most) before sleeping, so the screen can lock
/// first. Dropping the returned descriptors lets sleep go ahead.
pub fn delay_sleep() -> Option<gio::UnixFDList> {
    inhibit("sleep", "Lock the screen before sleeping", "delay")
}

fn inhibit(what: &str, why: &str, mode: &str) -> Option<gio::UnixFDList> {
    let bus = dbus::system()?;
    let args = (what, "Suave", why, mode).to_variant();
    match bus.call_with_unix_fd_list_sync(
        Some(LOGIND),
        LOGIND_PATH,
        LOGIND_MANAGER,
        "Inhibit",
        Some(&args),
        None,
        gio::DBusCallFlags::NONE,
        3000,
        gio::UnixFDList::NONE,
        gio::Cancellable::NONE,
    ) {
        Ok((_, fds)) => fds,
        Err(e) => {
            eprintln!("suave: logind refused the {what} inhibitor: {}", dbus::error_text(&e));
            None
        }
    }
}

/// Calls `f(true)` just before the computer sleeps and `f(false)` after it wakes up.
pub fn on_prepare_for_sleep(f: impl Fn(bool) + 'static) -> Option<gio::SignalSubscription> {
    let bus = dbus::system()?;
    Some(bus.subscribe_to_signal(
        Some(LOGIND),
        Some(LOGIND_MANAGER),
        Some("PrepareForSleep"),
        Some(LOGIND_PATH),
        None,
        gio::DBusSignalFlags::NONE,
        move |s| {
            if let Some((sleeping,)) = s.parameters.get::<(bool,)>() {
                f(sleeping);
            }
        },
    ))
}

/// `None` if UPower isn't running.
pub fn on_battery() -> Option<bool> {
    let bus = dbus::system()?;
    dbus::get(&bus, UPOWER, UPOWER_PATH, UPOWER, "OnBattery")?.get::<bool>()
}

pub fn lid_present() -> Option<bool> {
    let bus = dbus::system()?;
    dbus::get(&bus, UPOWER, UPOWER_PATH, UPOWER, "LidIsPresent")?.get::<bool>()
}

#[derive(Clone, Debug, PartialEq)]
pub struct Battery {
    pub percent: f64,
    pub charging: bool,
    pub full: bool,
    /// Seconds until empty (discharging) or full (charging); 0 if unknown.
    pub seconds_left: i64,
}

pub fn battery() -> Option<Battery> {
    let bus = dbus::system()?;
    parse_battery(&dbus::get_all(&bus, UPOWER, DISPLAY_DEVICE, "org.freedesktop.UPower.Device"))
}

/// Like `battery`, without blocking.
pub fn battery_async(done: impl FnOnce(Option<Battery>) + 'static) {
    let Some(bus) = dbus::system() else { return done(None) };
    dbus::get_all_async(&bus, UPOWER, DISPLAY_DEVICE, "org.freedesktop.UPower.Device", move |p| done(parse_battery(&p)));
}

pub fn parse_battery(p: &std::collections::HashMap<String, Variant>) -> Option<Battery> {
    // Type 2 = battery.
    if dbus::prop::<bool>(p, "IsPresent") != Some(true) || dbus::prop::<u32>(p, "Type") != Some(2) {
        return None;
    }
    // State: 1 charging, 2 discharging, 3 empty, 4 fully charged, 5/6 pending.
    let state = dbus::prop::<u32>(p, "State").unwrap_or(0);
    let charging = state == 1 || state == 5;
    Some(Battery {
        percent: dbus::prop::<f64>(p, "Percentage").unwrap_or(0.0),
        charging,
        full: state == 4,
        seconds_left: if charging {
            dbus::prop::<i64>(p, "TimeToFull").unwrap_or(0)
        } else {
            dbus::prop::<i64>(p, "TimeToEmpty").unwrap_or(0)
        },
    })
}

// ----- power-profiles-daemon -----

/// (bus name, object path, interface) for the new and the legacy API.
const PPD: [(&str, &str, &str); 2] = [
    ("org.freedesktop.UPower.PowerProfiles", "/org/freedesktop/UPower/PowerProfiles", "org.freedesktop.UPower.PowerProfiles"),
    ("net.hadess.PowerProfiles", "/net/hadess/PowerProfiles", "net.hadess.PowerProfiles"),
];

fn ppd() -> Option<(gio::DBusConnection, (&'static str, &'static str, &'static str))> {
    let bus = dbus::system()?;
    let api = PPD.into_iter().find(|(name, _, _)| dbus::has_owner(&bus, name))?;
    Some((bus, api))
}

pub struct Profiles {
    /// In display order: "power-saver", "balanced", "performance".
    pub available: Vec<String>,
    pub active: String,
}

/// `None` when power-profiles-daemon (or tuned-ppd) isn't running.
pub fn profiles() -> Option<Profiles> {
    let (bus, (name, path, iface)) = ppd()?;
    let props = dbus::get_all(&bus, name, path, iface);
    let active = dbus::prop::<String>(&props, "ActiveProfile")?;
    let mut available: Vec<String> = props
        .get("Profiles")
        .map(|list| {
            list.iter()
                .filter_map(|entry| {
                    let map = entry.get::<std::collections::HashMap<String, Variant>>()?;
                    map.get("Profile")?.get::<String>()
                })
                .collect()
        })
        .unwrap_or_default();
    let order = |p: &String| ["power-saver", "balanced", "performance"].iter().position(|o| o == p).unwrap_or(9);
    available.sort_by_key(order);
    available.dedup();
    Some(Profiles { available, active })
}

pub fn set_profile(profile: &str, done: impl FnOnce(Result<(), String>) + 'static) {
    let Some((bus, (name, path, iface))) = ppd() else {
        return done(Err("power-profiles-daemon isn't running".into()));
    };
    dbus::set_async(&bus, name, path, iface, "ActiveProfile", profile.to_variant(), move |r| {
        done(r.map(|_| ()).map_err(|e| dbus::error_text(&e)))
    });
}

pub fn profile_label(profile: &str) -> &str {
    match profile {
        "power-saver" => "Power Saver",
        "balanced" => "Balanced",
        "performance" => "Performance",
        other => other,
    }
}

// ----- Full CPU speed, where power-profiles-daemon has no Performance mode -----
//
// power-profiles-daemon only offers Performance when the hardware has a driver for it
// (intel_pstate or amd-pstate with energy preferences, or a firmware platform profile).
// Elsewhere Suave sets the CPU governor itself, through a small root helper started with
// pkexec. Its polkit rule lets the person at the computer do this without a password.

/// Where packages put the helper. Only root-owned locations: a helper anyone could
/// replace would hand out root without a password.
const HELPERS: [&str; 2] = ["/usr/lib/suave/suave-power-helper", "/usr/local/lib/suave/suave-power-helper"];
const CPUFREQ: &str = "/sys/devices/system/cpu/cpufreq";

fn helper() -> Option<&'static str> {
    HELPERS.into_iter().find(|p| std::path::Path::new(p).is_file())
}

fn governors() -> Vec<String> {
    let Ok(dir) = std::fs::read_dir(CPUFREQ) else { return Vec::new() };
    dir.flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("policy"))
        .filter_map(|e| std::fs::read_to_string(e.path().join("scaling_governor")).ok())
        .map(|g| g.trim().to_string())
        .collect()
}

/// Whether Suave can switch the CPU to full speed itself; `Err` says why not.
pub fn cpu_performance_available() -> Result<(), String> {
    let has_performance = std::fs::read_to_string(format!("{CPUFREQ}/policy0/scaling_available_governors"))
        .is_ok_and(|g| g.split_whitespace().any(|g| g == "performance"));
    if !has_performance {
        return Err("This computer doesn't let the system change the CPU speed.".into());
    }
    if helper().is_none() {
        return Err("Needs Suave installed system-wide (the Arch package, or install.sh --system).".into());
    }
    if !std::path::Path::new("/usr/bin/pkexec").exists() {
        return Err("Needs polkit (package \"polkit\").".into());
    }
    Ok(())
}

/// True when every CPU is running at full speed.
pub fn cpu_performance_active() -> bool {
    let g = governors();
    !g.is_empty() && g.iter().all(|g| g == "performance")
}

/// Switches the CPU to full speed (`true`) or back to normal, without blocking.
pub fn set_cpu_performance(on: bool, done: impl FnOnce(Result<(), String>) + 'static) {
    let Some(helper) = helper() else {
        return done(Err("the Suave power helper isn't installed".into()));
    };
    run_helper(helper, &[if on { "performance" } else { "default" }], done)
}

/// The level the battery stops charging at (100: no limit); `None` if this computer's
/// battery can't be limited.
pub fn charge_limit() -> Option<u32> {
    std::fs::read_dir("/sys/class/power_supply")
        .ok()?
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("BAT"))
        .find_map(|e| std::fs::read_to_string(e.path().join("charge_control_end_threshold")).ok()?.trim().parse().ok())
}

pub fn set_charge_limit(percent: u32, done: impl FnOnce(Result<(), String>) + 'static) {
    let Some(helper) = helper() else {
        return done(Err("the Suave power helper isn't installed".into()));
    };
    run_helper(helper, &["charge-limit", &percent.to_string()], done)
}

fn run_helper(helper: &str, args: &[&str], done: impl FnOnce(Result<(), String>) + 'static) {
    let argv: Vec<&std::ffi::OsStr> = ["pkexec", helper].into_iter().chain(args.iter().copied()).map(std::ffi::OsStr::new).collect();
    let process = match gio::Subprocess::newv(&argv, gio::SubprocessFlags::STDERR_PIPE) {
        Ok(p) => p,
        Err(e) => return done(Err(e.to_string())),
    };
    let p = process.clone();
    process.communicate_utf8_async(None, gio::Cancellable::NONE, move |r| {
        let result = match r {
            Ok(_) if p.is_successful() => Ok(()),
            Ok((_, stderr)) => {
                let text = stderr.map(|s| s.trim().trim_start_matches("suave-power-helper: ").to_string()).unwrap_or_default();
                // pkexec exits with 126 when authorization was refused or dismissed.
                Err(match p.exit_status() {
                    126 | 127 => "not allowed".to_string(),
                    _ if text.is_empty() => "the power helper failed".to_string(),
                    _ => text,
                })
            }
            Err(e) => Err(e.to_string()),
        };
        done(result)
    });
}

// ----- Power modes: power-profiles-daemon's, plus Suave's own Performance -----

/// One choice of the power mode buttons.
#[derive(Clone, Debug, PartialEq)]
pub struct PowerMode {
    /// "power-saver", "balanced" or "performance".
    pub id: String,
    /// Full speed set by Suave itself (power-profiles-daemon has no Performance here).
    pub by_suave: bool,
    /// Why it can't be used, if it can't.
    pub unavailable: Option<String>,
}

pub struct PowerModes {
    pub modes: Vec<PowerMode>,
    pub active: String,
    /// power-profiles-daemon is running.
    pub has_ppd: bool,
}

impl PowerModes {
    /// The next usable mode after the active one (for a button that cycles through them).
    pub fn next(&self) -> Option<&PowerMode> {
        let usable: Vec<&PowerMode> = self.modes.iter().filter(|m| m.unavailable.is_none()).collect();
        let i = usable.iter().position(|m| m.id == self.active)?;
        usable.get((i + 1) % usable.len()).copied().filter(|m| m.id != self.active)
    }
}

/// Reads the available power modes and the active one. Quick (one local D-Bus call).
pub fn power_modes() -> PowerModes {
    let ppd = profiles();
    let ppd_has_performance = ppd.as_ref().is_some_and(|p| p.available.iter().any(|m| m == "performance"));
    let mut modes: Vec<PowerMode> = match &ppd {
        Some(p) => p.available.iter().map(|m| PowerMode { id: m.clone(), by_suave: false, unavailable: None }).collect(),
        // "balanced" without power-profiles-daemon only undoes Suave's full speed.
        None => vec![PowerMode { id: "balanced".into(), by_suave: false, unavailable: None }],
    };
    let mut suave_fast = false;
    if !ppd_has_performance {
        let own = cpu_performance_available();
        suave_fast = own.is_ok() && cpu_performance_active();
        modes.push(PowerMode { id: "performance".into(), by_suave: true, unavailable: own.err() });
    }
    let active = if suave_fast {
        "performance".to_string()
    } else {
        ppd.as_ref().map(|p| p.active.clone()).unwrap_or_else(|| "balanced".into())
    };
    PowerModes { modes, active, has_ppd: ppd.is_some() }
}

/// Switches to `target`, coming from `current` (the state [`power_modes`] returned).
pub fn set_power_mode(target: &PowerMode, current: &PowerModes, done: impl FnOnce(Result<(), String>) + 'static) {
    let has_ppd = current.has_ppd;
    if target.by_suave {
        // Full speed: leave power-profiles-daemon on Balanced underneath.
        if has_ppd && current.active == "power-saver" {
            set_profile("balanced", |_| ());
        }
        return set_cpu_performance(true, move |r| {
            if r.is_ok() {
                crate::config::Config::update(|c| c.power.cpu_performance = true);
            }
            done(r)
        });
    }
    let id = target.id.clone();
    let set_ppd = move |done: Box<dyn FnOnce(Result<(), String>)>| {
        if has_ppd { set_profile(&id, done) } else { done(Ok(())) }
    };
    let leaving_suave = current.modes.iter().any(|m| m.by_suave && m.id == current.active);
    if leaving_suave {
        set_cpu_performance(false, move |r| match r {
            Ok(()) => {
                crate::config::Config::update(|c| c.power.cpu_performance = false);
                set_ppd(Box::new(done));
            }
            Err(e) => done(Err(e)),
        });
    } else {
        set_ppd(Box::new(done));
    }
}
