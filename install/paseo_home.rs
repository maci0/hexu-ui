//! The state folder of hexu and its link to the Paseo home, for hexu and hexu-ui.
//!
//! `~/.hexu/server/paseo` and `~/.paseo` are one folder under two names (with legacy
//! `~/.hexu/paseo` fallback), so hexu and upstream Paseo use the same sessions and workspaces.
//! It is one link to the whole folder: Paseo replaces files by renaming over them, which would
//! turn a link to a single file into a copy, and SQLite needs its log beside the database. The
//! shared `paseo.pid` also keeps two daemons from opening one database.

#[cfg(not(target_arch = "wasm32"))]
use hexu_home_api::{
    ConflictProbe, HexuHomeEnv, HomePlatform, HomeProbe, HomeSelection, PaseoHomeService, policy,
};
#[cfg(not(target_arch = "wasm32"))]
use hexu_paseo_home_plugin::paths::{self, DiskPresence};
use std::ffi::{OsStr, OsString};
use std::path::{Component, Path, PathBuf};
use std::{env, fs, io};

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn non_blank_os(value: &OsStr) -> Option<&OsStr> {
    match value.to_str() {
        Some(s) => paths::non_blank(Some(s)).map(|_| value),
        None => (!value.is_empty()).then_some(value),
    }
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn non_blank_os(value: &OsStr) -> Option<&OsStr> {
    match value.to_str() {
        Some(s) => (!s.trim().is_empty()).then_some(value),
        None => (!value.is_empty()).then_some(value),
    }
}

pub(crate) fn env_setting(name: &str) -> Option<OsString> {
    env::var_os(name).filter(|value| non_blank_os(value).is_some())
}

/// An absolute path without `.` and `..`. Links stay as they are.
fn absolute(path: &Path, base: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in base.join(path).components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            part => out.push(part),
        }
    }
    out
}

fn expand_path(raw: &Path, user: Option<&Path>, cwd: &Path) -> Option<PathBuf> {
    #[cfg(not(target_arch = "wasm32"))]
    if let (Some(raw_str), Some(cwd_str)) = (raw.to_str(), cwd.to_str()) {
        let user_str = if raw.strip_prefix("~").is_ok() {
            user?.to_str()
        } else {
            Some(user.and_then(Path::to_str).unwrap_or(""))
        };
        if let Some(user_str) = user_str {
            return Some(PathBuf::from(paths::expand_and_resolve(
                HomePlatform::current(),
                raw_str,
                user_str,
                cwd_str,
            )));
        }
    }
    match raw.strip_prefix("~") {
        Ok(tail) => {
            let user = user?;
            Some(if tail.as_os_str().is_empty() {
                user.to_path_buf()
            } else {
                user.join(tail)
            })
        }
        Err(_) => Some(absolute(raw, cwd)),
    }
}

/// `HEXU_HOME`, or `.hexu` in the folder of the user.
pub fn hexu_home(user: &Path) -> PathBuf {
    let cwd = env::current_dir().unwrap_or_default();
    match env_setting("HEXU_HOME") {
        Some(dir) => {
            expand_path(Path::new(&dir), Some(user), &cwd).unwrap_or_else(|| user.join(".hexu"))
        }
        None => user.join(".hexu"),
    }
}

/// The canonical Paseo home path (`<hexu_home>/server/paseo`).
pub fn server_paseo(user: &Path) -> PathBuf {
    hexu_home(user).join("server").join("paseo")
}

/// The legacy link to the Paseo home (`<hexu_home>/paseo`).
pub fn bridge(user: &Path) -> PathBuf {
    hexu_home(user).join("paseo")
}

#[cfg(not(target_arch = "wasm32"))]
fn exists(path: &Path) -> bool {
    path.symlink_metadata().is_ok()
}

#[cfg(not(target_arch = "wasm32"))]
fn same_dir(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn same_path(a: &Path, b: &Path) -> bool {
    if let (Some(sa), Some(sb)) = (a.to_str(), b.to_str()) {
        return paths::same_path(HomePlatform::current(), sa, sb);
    }
    a == b
}

#[cfg(not(target_arch = "wasm32"))]
fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    match path.to_str() {
        Some(raw) => PathBuf::from(paths::strip_verbatim_prefix(raw).into_owned()),
        None => path.to_path_buf(),
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn read_link_target(link: &Path) -> io::Result<PathBuf> {
    fs::read_link(link).map(|target| strip_verbatim_prefix(&target))
}

#[cfg(not(target_arch = "wasm32"))]
fn target(link: &Path) -> Option<PathBuf> {
    let raw = read_link_target(link).ok()?;
    Some(absolute(&raw, link.parent()?))
}

#[cfg(not(target_arch = "wasm32"))]
fn legacy_probe(
    legacy: &Path,
    server: &Path,
    upstream: Option<&Path>,
) -> Option<(PathBuf, Option<PathBuf>)> {
    let (resolved, raw_target) = match read_link_target(legacy) {
        Ok(raw) => {
            let resolved = absolute(&raw, legacy.parent()?);
            (resolved, Some(raw))
        }
        Err(_) if legacy.is_dir() => (legacy.to_path_buf(), None),
        Err(_) => return None,
    };
    let gone = upstream.is_some_and(|u| {
        same_path(&resolved, u)
            && (!exists(u) || target(u).is_some_and(|to| same_path(&to, server)))
    });
    (!gone && !same_path(&resolved, server)).then_some((resolved, raw_target))
}

#[cfg(not(target_arch = "wasm32"))]
fn upstream_present(upstream: &Path, server: &Path) -> bool {
    exists(upstream)
        && !same_path(upstream, server)
        && !target(upstream).is_some_and(|to| same_path(&to, server))
}

/// Resolve the active Paseo home through the bound `host.paseo-home` v1 service and
/// `hexu_paseo_home_plugin::paths`, enforcing `--home > HEXU_HOME > PASEO_HOME > ~/.hexu/server/paseo`
/// with whitespace-only env var filtering and legacy/upstream disk fallbacks.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn resolve_with(
    cli_home: Option<&OsStr>,
    env_hexu_home: Option<&OsStr>,
    env_paseo_home: Option<&OsStr>,
    user_home: Option<&Path>,
    cwd: &Path,
    service: &dyn PaseoHomeService,
) -> Option<PathBuf> {
    let cli_clean = cli_home.and_then(non_blank_os);
    let hexu_clean = env_hexu_home.and_then(non_blank_os);
    let paseo_clean = env_paseo_home.and_then(non_blank_os);

    if let (Some(user), Some(cwd_str)) = (user_home.and_then(Path::to_str), cwd.to_str())
        && cli_clean.is_none_or(|v| v.to_str().is_some())
        && hexu_clean.is_none_or(|v| v.to_str().is_some())
        && paseo_clean.is_none_or(|v| v.to_str().is_some())
    {
        let inputs = HexuHomeEnv {
            platform: HomePlatform::current(),
            user_home: user,
            cwd: cwd_str,
            cli_home: cli_clean.and_then(OsStr::to_str),
            hexu_home: hexu_clean.and_then(OsStr::to_str),
            paseo_home: paseo_clean.and_then(OsStr::to_str),
        };
        let layout = paths::resolve_layout(&inputs);
        let server = Path::new(&layout.server_paseo);
        let legacy = Path::new(&layout.legacy_paseo);
        let upstream = Path::new(&layout.upstream);

        let server_present = exists(server);
        let legacy_info = legacy_probe(legacy, server, Some(upstream));
        let legacy_target_str = legacy_info
            .as_ref()
            .and_then(|(_, raw)| raw.as_deref())
            .and_then(Path::to_str);
        let upstream_is_present = upstream_present(upstream, server);
        let upstream_same_as_server = same_dir(upstream, server);

        if legacy_info
            .as_ref()
            .is_none_or(|(_, raw)| raw.is_none() || legacy_target_str.is_some())
        {
            let (_selection, path) = paths::resolve_with_service(
                service,
                &inputs,
                DiskPresence {
                    server_paseo_present: server_present,
                    legacy_paseo_present: legacy_info.is_some(),
                    legacy_target: legacy_target_str,
                    upstream_present: upstream_is_present,
                    upstream_same_as_server,
                },
            );
            return Some(PathBuf::from(path));
        }
    }

    // Fallback when `user_home` is absent or any path/env var is non-UTF-8.
    let explicit_cli = match cli_clean {
        Some(raw) => Some(expand_path(Path::new(raw), user_home, cwd)?),
        None => None,
    };
    let hexu_dir = match hexu_clean {
        Some(raw) => Some(expand_path(Path::new(raw), user_home, cwd)?),
        None => user_home.map(|u| u.join(".hexu")),
    };
    let default_upstream = user_home.map(|u| u.join(".paseo"));

    if let Some(explicit) = explicit_cli {
        let selection = service.resolve(HomeProbe {
            has_override: true,
            server_paseo_present: false,
            legacy_paseo_present: false,
            upstream_present: false,
        });
        return Some(match selection {
            HomeSelection::ExplicitOverride => explicit,
            HomeSelection::ServerPaseo | HomeSelection::DefaultServerPaseo => hexu_dir
                .map(|h| h.join("server").join("paseo"))
                .unwrap_or(explicit),
            HomeSelection::LegacyPaseo => hexu_dir.map(|h| h.join("paseo")).unwrap_or(explicit),
            HomeSelection::UpstreamFallback => default_upstream.unwrap_or(explicit),
        });
    }

    let Some(hexu) = hexu_dir else {
        let raw = paseo_clean?;
        let explicit = expand_path(Path::new(raw), user_home, cwd)?;
        let _selection = service.resolve(HomeProbe {
            has_override: true,
            server_paseo_present: false,
            legacy_paseo_present: false,
            upstream_present: false,
        });
        return Some(explicit);
    };

    let server = hexu.join("server").join("paseo");
    let legacy = hexu.join("paseo");
    let paseo_dir = match paseo_clean {
        Some(raw) => Some(expand_path(Path::new(raw), user_home, cwd)?),
        None => None,
    };
    let upstream = match (hexu_clean, paseo_dir.as_ref()) {
        (Some(_), Some(dir)) if !dir.starts_with(&server) && !server.starts_with(dir) => {
            Some(dir.clone())
        }
        _ => default_upstream,
    };

    let server_present = exists(&server);
    let legacy_info = legacy_probe(&legacy, &server, upstream.as_deref());
    let upstream_is_present = upstream
        .as_deref()
        .is_some_and(|u| upstream_present(u, &server));
    let current_is_upstream = policy::resolve_home_selection(
        false,
        server_present,
        legacy_info.is_some(),
        upstream_is_present,
    ) == policy::SELECTION_UPSTREAM_FALLBACK;
    let paseo_matches_default = paseo_dir.as_deref().is_some_and(|dir| {
        same_path(dir, &server)
            || upstream
                .as_deref()
                .is_some_and(|u| same_path(dir, u) && (current_is_upstream || same_dir(u, &server)))
    });
    // Explicit `--home` returned above; otherwise `HEXU_HOME` supersedes `PASEO_HOME`, and
    // `PASEO_HOME` only overrides when it differs from the default resolved home.
    let has_override = hexu_clean.is_none() && paseo_dir.is_some() && !paseo_matches_default;
    let selection = service.resolve(HomeProbe {
        has_override,
        server_paseo_present: server_present,
        legacy_paseo_present: legacy_info.is_some(),
        upstream_present: upstream_is_present,
    });
    Some(match selection {
        HomeSelection::ExplicitOverride => paseo_dir.filter(|_| has_override).unwrap_or(server),
        HomeSelection::ServerPaseo | HomeSelection::DefaultServerPaseo => server,
        HomeSelection::LegacyPaseo => legacy_info.map(|(d, _)| d).unwrap_or(legacy),
        HomeSelection::UpstreamFallback => upstream.unwrap_or(server),
    })
}

/// The Paseo home for `user` resolved through the bound `host.paseo-home` v1 policy service:
/// existing `<hexu_home>/server/paseo`, legacy `<hexu_home>/paseo` target/folder, existing
/// `~/.paseo`, or default `<hexu_home>/server/paseo`.
///
/// Follows one link only. Paseo stores paths below its home, which must not change if `~/.paseo` is
/// a link too.
#[cfg(not(target_arch = "wasm32"))]
pub fn linked(user: &Path) -> PathBuf {
    let cwd = env::current_dir().unwrap_or_default();
    let env_hexu = env_setting("HEXU_HOME");
    resolve_with(
        None,
        env_hexu.as_deref(),
        None,
        Some(user),
        &cwd,
        crate::core_services::paseo_home(),
    )
    .unwrap_or_else(|| server_paseo(user))
}

#[cfg(target_arch = "wasm32")]
pub fn linked(user: &Path) -> PathBuf {
    server_paseo(user)
}

/// Makes `<hexu_home>/server/paseo` and `~/.paseo` one folder. Returns whether the canonical home
/// is new.
///
/// Fails with `NotFound` if an existing link leads to a folder that is gone, such as one on a drive
/// that is not connected: starting a daemon there would begin an empty home.
#[cfg(not(target_arch = "wasm32"))]
pub fn link(user: &Path) -> io::Result<bool> {
    let home = server_paseo(user);
    let legacy = bridge(user);
    let upstream = user.join(".paseo");
    let legacy_info = legacy_probe(&legacy, &home, Some(&upstream));
    let service = crate::core_services::paseo_home();
    let selection = service.resolve(HomeProbe {
        has_override: false,
        server_paseo_present: exists(&home),
        legacy_paseo_present: legacy_info.is_some(),
        upstream_present: upstream_present(&upstream, &home),
    });
    let is_new = !matches!(selection, HomeSelection::ServerPaseo);
    match selection {
        HomeSelection::LegacyPaseo | HomeSelection::UpstreamFallback => {
            let dir = match selection {
                HomeSelection::LegacyPaseo => legacy_info.unwrap().0,
                _ => upstream.clone(),
            };
            let preflight = service.preflight(ConflictProbe {
                broken_link: !dir.is_dir(),
                needs_alias_link: true,
                ..ConflictProbe::default()
            });
            if preflight.is_blocking() {
                return Err(missing(&home, &dir));
            }
            private_dir(home.parent().unwrap_or(&home))?;
            link_once(&dir, &home)?;
        }
        HomeSelection::DefaultServerPaseo => private_dir(&home)?,
        HomeSelection::ServerPaseo if !home.is_dir() => match target(&home) {
            Some(dir) if same_path(&dir, &upstream) && !exists(&dir) => private_dir(&dir)?,
            Some(dir) => {
                let preflight = service.preflight(ConflictProbe {
                    broken_link: true,
                    ..ConflictProbe::default()
                });
                debug_assert!(preflight.is_blocking());
                return Err(missing(&home, &dir));
            }
            None => {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("{} is not a folder or a link to one", home.display()),
                ));
            }
        },
        HomeSelection::ServerPaseo | HomeSelection::ExplicitOverride => {}
    }
    if !exists(&upstream) {
        private_dir(upstream.parent().unwrap_or(&upstream))?;
        link_once(&home, &upstream)?;
    }
    Ok(is_new)
}

#[cfg(target_arch = "wasm32")]
pub fn link(_user: &Path) -> io::Result<bool> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(not(target_arch = "wasm32"))]
fn missing(link: &Path, dir: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::NotFound,
        format!(
            "{} leads to {}, which is not a folder",
            link.display(),
            dir.display()
        ),
    )
}

#[cfg(not(target_arch = "wasm32"))]
fn link_once(target: &Path, link: &Path) -> io::Result<()> {
    match link_dir(target, link) {
        // Another hexu was faster.
        Err(_) if link.is_dir() => Ok(()),
        done => done,
    }
}

fn private_dir(path: &Path) -> io::Result<()> {
    if path.is_dir() {
        return Ok(());
    }
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)
}

#[cfg(unix)]
fn link_dir(target: &Path, link: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

/// Windows allows symbolic links only to administrators and in developer mode, junctions to all.
#[cfg(windows)]
fn link_dir(target: &Path, link: &Path) -> io::Result<()> {
    use std::os::windows::process::CommandExt;
    if std::os::windows::fs::symlink_dir(target, link).is_ok() {
        return Ok(());
    }
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    // The paths go through the environment, so cmd does not parse them as part of the command.
    let done = std::process::Command::new("cmd.exe")
        .args([
            "/D",
            "/V:ON",
            "/C",
            "mklink /J \"!HEXU_LINK!\" \"!HEXU_TARGET!\"",
        ])
        .env("HEXU_LINK", link)
        .env("HEXU_TARGET", target)
        .creation_flags(CREATE_NO_WINDOW)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()?;
    if done.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "cannot link {} to {}",
            link.display(),
            target.display()
        )))
    }
}

#[cfg(not(any(unix, windows)))]
fn link_dir(_: &Path, _: &Path) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    fn user(name: &str) -> PathBuf {
        let dir = env::temp_dir().join(format!("hexu-home-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    // Tests call `resolve_with` explicitly when testing env vars so they never race on process env.
    #[test]
    fn the_link_shares_the_paseo_home_both_ways() {
        let user = user("share");
        let service = crate::core_services::paseo_home();
        assert_eq!(
            resolve_with(None, None, None, Some(&user), &user, service).unwrap(),
            user.join(".hexu/server/paseo"),
            "fresh default is canonical server/paseo"
        );
        // Existing upstream ~/.paseo falls back before linking.
        fs::create_dir_all(user.join(".paseo")).unwrap();
        assert_eq!(
            resolve_with(None, None, None, Some(&user), &user, service).unwrap(),
            user.join(".paseo")
        );
        fs::remove_dir_all(user.join(".paseo")).unwrap();

        // Linking a fresh user creates ~/.hexu/server/paseo and aliases ~/.paseo to it.
        if env_setting("HEXU_HOME").is_none() {
            assert!(link(&user).unwrap());
            assert!(!link(&user).unwrap(), "a second call changes nothing");
            assert_eq!(linked(&user), server_paseo(&user));
            fs::write(user.join(".paseo/paseo.db"), "from paseo").unwrap();
            assert_eq!(
                fs::read_to_string(server_paseo(&user).join("paseo.db")).unwrap(),
                "from paseo"
            );
            // As Paseo writes its files: replaced by a rename, through either path.
            fs::write(server_paseo(&user).join("new"), "from hexu").unwrap();
            fs::rename(
                server_paseo(&user).join("new"),
                server_paseo(&user).join("paseo.db"),
            )
            .unwrap();
            assert_eq!(
                fs::read_to_string(user.join(".paseo/paseo.db")).unwrap(),
                "from hexu"
            );
            assert!(fs::read_link(user.join(".paseo")).is_ok());
        }
        fs::remove_dir_all(user).unwrap();
    }

    #[test]
    fn a_folder_in_place_of_the_legacy_link_is_preserved() {
        let user = user("own");
        let service = crate::core_services::paseo_home();
        let legacy = user.join(".hexu/paseo");
        fs::create_dir_all(&legacy).unwrap();
        assert_eq!(
            resolve_with(None, None, None, Some(&user), &user, service).unwrap(),
            legacy
        );
        assert!(!user.join(".paseo").exists());
        fs::remove_dir_all(user).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_link_elsewhere_is_followed_once_and_must_lead_somewhere() {
        use std::os::unix::fs::symlink;
        let user = user("elsewhere");
        let service = crate::core_services::paseo_home();
        let legacy = user.join(".hexu/paseo");
        fs::create_dir_all(user.join("drive/real")).unwrap();
        fs::create_dir_all(user.join(".hexu")).unwrap();
        // `~/.paseo` is a link itself: the paths stay below `~/.paseo`.
        symlink(user.join("drive/real"), user.join(".paseo")).unwrap();
        symlink("../.paseo", &legacy).unwrap();
        assert_eq!(
            resolve_with(None, None, None, Some(&user), &user, service).unwrap(),
            user.join(".paseo")
        );
        fs::remove_file(&legacy).unwrap();
        symlink(user.join("drive/gone"), &legacy).unwrap();
        assert_eq!(
            resolve_with(None, None, None, Some(&user), &user, service).unwrap(),
            user.join("drive/gone")
        );
        if env_setting("HEXU_HOME").is_none() {
            assert_eq!(link(&user).unwrap_err().kind(), io::ErrorKind::NotFound);
            assert!(
                !user.join("drive/gone").exists(),
                "no empty home on a missing drive"
            );
        }
        fs::remove_dir_all(user).unwrap();
    }

    #[test]
    fn env_precedence_whitespace_trimming_and_tilde_expansion_parity() {
        let user = user("parity");
        let service = crate::core_services::paseo_home();
        let cwd = &user;

        // 1. Fresh default -> ~/.hexu/server/paseo
        assert_eq!(
            resolve_with(None, None, None, Some(&user), cwd, service).unwrap(),
            user.join(".hexu/server/paseo")
        );

        // 2. Empty and whitespace-only env vars are ignored -> ~/.hexu/server/paseo
        assert_eq!(
            resolve_with(
                Some(OsStr::new("  \t\n ")),
                Some(OsStr::new("   ")),
                Some(OsStr::new("\t\n ")),
                Some(&user),
                cwd,
                service,
            )
            .unwrap(),
            user.join(".hexu/server/paseo")
        );

        // 3. HEXU_HOME supersedes PASEO_HOME for canonical resolution
        let custom_hexu = user.join("srv-hexu");
        let custom_paseo = user.join("srv-paseo");
        assert_eq!(
            resolve_with(
                None,
                Some(custom_hexu.as_os_str()),
                Some(custom_paseo.as_os_str()),
                Some(&user),
                cwd,
                service,
            )
            .unwrap(),
            custom_hexu.join("server/paseo")
        );

        // 4. PASEO_HOME overrides when HEXU_HOME is unset or blank
        assert_eq!(
            resolve_with(
                None,
                Some(OsStr::new(" \t ")),
                Some(custom_paseo.as_os_str()),
                Some(&user),
                cwd,
                service,
            )
            .unwrap(),
            custom_paseo
        );

        // 5. Tilde expansion in PASEO_HOME and HEXU_HOME
        assert_eq!(
            resolve_with(
                None,
                None,
                Some(OsStr::new("~/alt-paseo")),
                Some(&user),
                cwd,
                service,
            )
            .unwrap(),
            user.join("alt-paseo")
        );
        assert_eq!(
            resolve_with(
                None,
                Some(OsStr::new("~/alt-hexu")),
                None,
                Some(&user),
                cwd,
                service,
            )
            .unwrap(),
            user.join("alt-hexu/server/paseo")
        );

        // 6. Explicit --home beats HEXU_HOME and PASEO_HOME
        let explicit = user.join("explicit");
        assert_eq!(
            resolve_with(
                Some(explicit.as_os_str()),
                Some(custom_hexu.as_os_str()),
                Some(custom_paseo.as_os_str()),
                Some(&user),
                cwd,
                service,
            )
            .unwrap(),
            explicit
        );

        // 7. Existing canonical server/paseo beats legacy ~/.hexu/paseo and upstream ~/.paseo
        fs::create_dir_all(user.join(".paseo")).unwrap();
        assert_eq!(
            resolve_with(None, None, None, Some(&user), cwd, service).unwrap(),
            user.join(".paseo")
        );
        fs::create_dir_all(user.join(".hexu/paseo")).unwrap();
        assert_eq!(
            resolve_with(None, None, None, Some(&user), cwd, service).unwrap(),
            user.join(".hexu/paseo")
        );
        fs::create_dir_all(user.join(".hexu/server/paseo")).unwrap();
        assert_eq!(
            resolve_with(None, None, None, Some(&user), cwd, service).unwrap(),
            user.join(".hexu/server/paseo")
        );

        fs::remove_dir_all(user).unwrap();
    }

    #[test]
    fn fallback_branch_preserves_override_and_upstream_precedence() {
        let user = user("fallback");
        let service = crate::core_services::paseo_home();
        let custom_hexu = user.join("srv-hexu");
        let custom_paseo = user.join("srv-paseo");

        // Missing `user_home` enters the fallback branch: `HEXU_HOME` supersedes `PASEO_HOME`.
        assert_eq!(
            resolve_with(
                None,
                Some(custom_hexu.as_os_str()),
                Some(custom_paseo.as_os_str()),
                None,
                &user,
                service,
            )
            .unwrap(),
            custom_hexu.join("server/paseo")
        );

        // When `custom_paseo` exists and `server/paseo` does not, `HEXU_HOME` + `PASEO_HOME`
        // treats disjoint `PASEO_HOME` as upstream fallback rather than explicit override.
        fs::create_dir_all(&custom_paseo).unwrap();
        assert_eq!(
            resolve_with(
                None,
                Some(custom_hexu.as_os_str()),
                Some(custom_paseo.as_os_str()),
                None,
                &user,
                service,
            )
            .unwrap(),
            custom_paseo
        );

        // Non-UTF-8 paths also exercise the fallback branch without concrete plugin policy imports.
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            let raw_override = user.join(OsStr::from_bytes(b"paseo-\xff"));
            assert_eq!(
                resolve_with(
                    None,
                    None,
                    Some(raw_override.as_os_str()),
                    Some(&user),
                    &user,
                    service,
                )
                .unwrap(),
                raw_override
            );
            assert_eq!(
                resolve_with(
                    None,
                    Some(custom_hexu.as_os_str()),
                    Some(raw_override.as_os_str()),
                    Some(&user),
                    &user,
                    service,
                )
                .unwrap(),
                custom_hexu.join("server/paseo")
            );
        }

        fs::remove_dir_all(user).unwrap();
    }
}
