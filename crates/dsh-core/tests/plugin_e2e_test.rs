use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use dsh_core::process::{atomic_json, read_json};
use dsh_core::validation::{CORE, OFFICIAL};
use dsh_core::{Config, RangeStatus, RealMaintenance, Request, Response};
use flate2::write::GzEncoder;
use flate2::Compression;
use serde_json::{json, Value};
use sha2::{Digest, Sha512};
use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;

const NAME: &str = "@dsh-shell-test/plugin";

fn tar_header(path: &str, size: usize) -> [u8; 512] {
    let mut hdr = [0u8; 512];
    let name_bytes = path.as_bytes();
    hdr[..name_bytes.len()].copy_from_slice(name_bytes);
    hdr[100..108].copy_from_slice(b"0000644\0");
    hdr[108..116].copy_from_slice(b"0000000\0");
    hdr[116..124].copy_from_slice(b"0000000\0");
    let size_oct = format!("{size:011o}\0");
    hdr[124..136].copy_from_slice(size_oct.as_bytes());
    hdr[136..148].copy_from_slice(b"00000000000\0");
    hdr[148..156].copy_from_slice(b"        ");
    hdr[156] = b'0';
    hdr[257..263].copy_from_slice(b"ustar\0");
    hdr[263..265].copy_from_slice(b"00");
    let cksum: u32 = hdr.iter().map(|&b| b as u32).sum();
    let cksum_str = format!("{cksum:06o}\0 ");
    hdr[148..156].copy_from_slice(cksum_str.as_bytes());
    hdr
}

fn append_tar_entry(tar: &mut Vec<u8>, path: &str, data: &[u8]) {
    tar.extend_from_slice(&tar_header(path, data.len()));
    tar.extend_from_slice(data);
    let rem = data.len() % 512;
    if rem != 0 {
        tar.extend_from_slice(&vec![0u8; 512 - rem]);
    }
}

fn make_archive(version: &str) -> (Value, Vec<u8>) {
    let peer_range = if version == "1.0.0" {
        "^0.1.5-rc.1"
    } else {
        "^0.1.7-rc.1"
    };
    let data = json!({
        "name": NAME,
        "version": version,
        "dsh": { "bundle": { "patch": "./cordis.patch.yml" } },
        "peerDependencies": { (CORE): peer_range },
        "peerDependenciesMeta": { (CORE): { "optional": true } },
        "engines": { "node": ">=20" },
        "scripts": {
            "postinstall": "node -e \"require('fs').writeFileSync('postinstall-ran','bad')\""
        }
    });

    let mut tar = Vec::new();
    let pkg_json = serde_json::to_vec(&data).unwrap();
    append_tar_entry(&mut tar, "package/package.json", &pkg_json);
    append_tar_entry(&mut tar, "package/cordis.patch.yml", b"[]\n");
    tar.extend_from_slice(&[0u8; 1024]);

    let mut gz = GzEncoder::new(Vec::new(), Compression::default());
    gz.write_all(&tar).unwrap();
    (data, gz.finish().unwrap())
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(val) = u8::from_str_radix(hex, 16) {
                    out.push(val);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn has_file_named(root: &std::path::Path, target: &str) -> bool {
    let Ok(entries) = fs::read_dir(root) else {
        return false;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.file_name().and_then(|n| n.to_str()) == Some(target) {
            return true;
        }
        if p.is_dir() && has_file_named(&p, target) {
            return true;
        }
    }
    false
}

#[test]
fn plugin_management_end_to_end_with_loopback_registry() {
    let mut packages: HashMap<String, (Value, Vec<u8>)> = HashMap::new();
    for v in ["1.0.0", "1.1.0"] {
        packages.insert(v.to_string(), make_archive(v));
    }

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_c = stop.clone();

    let server_thread = thread::spawn(move || {
        while !stop_c.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let pkgs = packages.clone();
                    thread::spawn(move || {
                        let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(5)));
                        let mut reader = BufReader::new(stream.try_clone().unwrap());
                        let mut req_line = String::new();
                        if reader.read_line(&mut req_line).unwrap_or(0) == 0 {
                            return;
                        }
                        loop {
                            let mut h = String::new();
                            if reader.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" || h == "\n" {
                                break;
                            }
                        }
                        let raw_path = req_line.split_whitespace().nth(1).unwrap_or("/");
                        let path = percent_decode(raw_path.split('?').next().unwrap_or("/"));
                        let (status, content_type, body): (&str, &str, Vec<u8>) =
                            if let Some(ver_file) = path.strip_prefix("/archives/") {
                                let ver = ver_file.strip_suffix(".tgz").unwrap_or("");
                                if let Some((_, raw)) = pkgs.get(ver) {
                                    ("200 OK", "application/octet-stream", raw.clone())
                                } else {
                                    ("404 Not Found", "text/plain", b"not found".to_vec())
                                }
                            } else if path == format!("/{NAME}") {
                                let mut versions_obj = serde_json::Map::new();
                                for (ver, (data, raw)) in &pkgs {
                                    let mut obj = data.clone();
                                    let digest = Sha512::digest(raw);
                                    let integrity = format!("sha512-{}", BASE64.encode(digest));
                                    obj["dist"] = json!({
                                        "tarball": format!("http://127.0.0.1:{port}/archives/{ver}.tgz"),
                                        "integrity": integrity
                                    });
                                    versions_obj.insert(ver.clone(), obj);
                                }
                                let manifest = json!({
                                    "name": NAME,
                                    "dist-tags": { "latest": "1.1.0" },
                                    "versions": versions_obj
                                });
                                (
                                    "200 OK",
                                    "application/json",
                                    serde_json::to_vec(&manifest).unwrap(),
                                )
                            } else {
                                ("404 Not Found", "text/plain", b"not found".to_vec())
                            };
                        let header = format!(
                            "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = stream.write_all(header.as_bytes());
                        let _ = stream.write_all(&body);
                    });
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(std::time::Duration::from_millis(10));
                }
                Err(_) => break,
            }
        }
    });

    let root = std::env::temp_dir().join(format!("dsh-plugin-test-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&root).unwrap();
    let res = std::panic::catch_unwind(|| {
        let config = Config {
            home: root.to_string_lossy().into_owned(),
            port: 13089,
            core_executable: Some(root.join("no-kernel").to_string_lossy().into_owned()),
            ..Default::default()
        };
        let manager = RealMaintenance::new(config).unwrap();
        let registry = format!("http://127.0.0.1:{port}");
        manager.set_env("npm_config_registry", &registry);
        manager.set_env("npm_config_cache", root.join("cache").to_string_lossy().as_ref());
        manager.set_env("npm_config_store_dir", root.join("store").to_string_lossy().as_ref());
        manager.set_env("NO_PROXY", "127.0.0.1,localhost");
        manager.set_env("no_proxy", "127.0.0.1,localhost");

        let profile = root.join(".dsh/profiles/web");
        atomic_json(
            &profile.join("package.json"),
            &json!({"private": true, "dependencies": {}, "dsh": {"profile": {"bundles": OFFICIAL}}}),
        )
        .unwrap();
        fs::write(
            profile.join(".npmrc"),
            format!(
                "registry={registry}\nupdate-notifier=false\nstore-dir={}\n",
                root.join("store").display()
            ),
        )
        .unwrap();

        assert!(manager.inventory().core.is_none());
        let vers = manager.versions(NAME).unwrap();
        assert_eq!(vers.versions, vec!["1.1.0", "1.0.0"]);
        assert_eq!(vers.tags.get("latest").map(String::as_str), Some("1.1.0"));

        let Response::VersionInfo(info) = manager
            .dispatch(Request::VersionInfo {
                package: NAME.into(),
                version: "1.1.0".into(),
            })
            .unwrap()
        else {
            panic!("expected VersionInfo");
        };
        assert_eq!(info.core_status, RangeStatus::Unknown);
        assert_eq!(info.checks[0].range, "^0.1.7-rc.1");
        assert_eq!(info.checks[0].name, CORE);
        assert_eq!(info.engines[0].status, RangeStatus::Match);

        for ver in ["1.0.0", "1.1.0", "1.0.0"] {
            manager
                .dispatch(Request::PluginInstall {
                    profile: "web".into(),
                    package: NAME.into(),
                    version: ver.into(),
                })
                .unwrap();
            let pkg: Value = read_json(&profile.join("package.json")).unwrap();
            assert_eq!(pkg["dependencies"][NAME], ver);
            let installed: Value = read_json(&profile.join("node_modules").join(NAME).join("package.json")).unwrap();
            assert_eq!(installed["version"], ver);
            let bundles = pkg["dsh"]["profile"]["bundles"].as_array().unwrap();
            assert!(bundles.iter().any(|v| v.as_str() == Some(NAME)));
            assert!(!has_file_named(&root, "postinstall-ran"));
        }

        manager
            .dispatch(Request::PluginToggle {
                profile: "web".into(),
                package: NAME.into(),
                enabled: false,
            })
            .unwrap();
        let pkg_disabled: Value = read_json(&profile.join("package.json")).unwrap();
        assert!(!pkg_disabled["dsh"]["profile"]["bundles"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v.as_str() == Some(NAME)));

        manager
            .dispatch(Request::PluginRemove {
                profile: "web".into(),
                package: NAME.into(),
            })
            .unwrap();
        let pkg_removed: Value = read_json(&profile.join("package.json")).unwrap();
        assert!(pkg_removed
            .get("dependencies")
            .and_then(|d| d.get(NAME))
            .is_none());
    });

    stop.store(true, Ordering::Relaxed);
    let _ = server_thread.join();
    let _ = fs::remove_dir_all(&root);
    if let Err(payload) = res {
        std::panic::resume_unwind(payload);
    }
}
