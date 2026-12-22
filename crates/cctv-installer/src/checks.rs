//! What the landing page says about the host.
use crate::{
    compose::{self, docker},
    host::{Host, Kind},
    problem::{Problem, problem},
    systemd,
};
use serde::Serialize;
use std::{fs, net::TcpListener, path::Path};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Ok,
    Warning,
    Blocking,
}

#[derive(Debug, Clone, Serialize)]
pub struct Check {
    pub id: &'static str,
    pub level: Level,
    pub result: Problem,
    /// A command that puts it right.
    pub fix: Option<String>,
}

pub fn ok(id: &'static str, result: Problem) -> Check {
    Check {
        id,
        level: Level::Ok,
        result,
        fix: None,
    }
}
pub fn warning(id: &'static str, result: Problem) -> Check {
    Check {
        id,
        level: Level::Warning,
        result,
        fix: None,
    }
}
pub fn blocking(id: &'static str, result: Problem, fix: Option<String>) -> Check {
    Check {
        id,
        level: Level::Blocking,
        result,
        fix,
    }
}

const GB: u64 = 1_000_000_000;

pub async fn all(host: &Host) -> Vec<Check> {
    let mut out = match host.kind {
        Kind::Compose => {
            let (docker, other) = tokio::join!(engine(host), another(host));
            let mut out = docker;
            out.push(other);
            out
        }
        Kind::Systemd => systemd::checks(host).await,
    };
    out.push(camera(host));
    out.push(encoder(host));
    out.push(memory());
    out
}

async fn ask(args: &[&str]) -> Result<String, String> {
    let out = docker(args).output().await.map_err(|e| e.to_string())?;
    let text = |b: &[u8]| String::from_utf8_lossy(b).trim().to_owned();
    if out.status.success() {
        Ok(text(&out.stdout))
    } else {
        Err(text(&out.stderr))
    }
}

async fn engine(host: &Host) -> Vec<Check> {
    let info = match ask(&["info", "--format", "{{json .}}"]).await {
        Ok(i) => serde_json::from_str::<serde_json::Value>(&i).unwrap_or_default(),
        Err(e) => {
            return vec![blocking(
                "docker",
                problem("docker_unreachable", e),
                Some("sudo systemctl restart docker".into()),
            )];
        }
    };
    let version = info["ServerVersion"].as_str().unwrap_or("?");
    let rootless = info["SecurityOptions"].as_array().is_some_and(|o| {
        o.iter()
            .any(|o| o.as_str().is_some_and(|o| o.contains("rootless")))
    });
    let first = if rootless {
        blocking(
            "docker",
            problem("docker_rootless", "rootless Docker cannot open cameras"),
            None,
        )
    } else {
        ok(
            "docker",
            problem("docker_ok", "Docker works").with("version", version),
        )
    };
    let dir = info["DockerRootDir"].as_str().unwrap_or("/var/lib/docker");
    // The images are there already.
    let space = space(host, Path::new(dir), 2 * GB, 6 * GB);
    vec![first, images(host).await, space]
}

/// Nothing is built or pulled during the installation, so all must be there.
async fn images(host: &Host) -> Check {
    let missing = |e: String| {
        let p = problem("images_missing", "program images are missing").with("detail", e);
        blocking("build", p, Some("docker compose up -d --build".into()))
    };
    let names = match compose::images(host).await {
        Ok(n) => n,
        Err(e) => return missing(format!("{e:#}")),
    };
    for n in &names {
        if ask(&["image", "inspect", "--format", "{{.Id}}", n])
            .await
            .is_err()
        {
            return missing(n.clone());
        }
    }
    ok("build", problem("build_ok", "the images are there"))
}

/// Room for programs and images.
pub fn space(host: &Host, at: &Path, least: u64, good: u64) -> Check {
    let Some(free) = at
        .ancestors()
        .find_map(|p| rustix::fs::statvfs(host.inside(p)).ok())
        .map(|s| s.f_bavail * s.f_frsize)
    else {
        return warning(
            "space",
            problem("space_unknown", "free space cannot be read"),
        );
    };
    let p = |code| {
        problem(code, "free space")
            .with("free", free)
            .with("path", at.to_string_lossy())
    };
    match free {
        f if f < least => blocking(
            "space",
            p("space_none").with("needed", least),
            (host.kind == Kind::Compose).then(|| "docker system prune".into()),
        ),
        f if f < good => warning("space", p("space_little")),
        _ => ok("space", p("space_ok")),
    }
}

async fn another(host: &Host) -> Check {
    if host
        .inside(Path::new("/etc/systemd/system/cctv.service"))
        .exists()
    {
        return blocking(
            "earlier",
            problem("earlier_systemd", "installed with systemd"),
            Some("sudo deploy/systemd/install.sh --uninstall".into()),
        );
    }
    let format =
        "{{.Label \"com.docker.compose.project\"}}\t{{.Label \"com.docker.compose.service\"}}";
    let running = ask(&[
        "ps",
        "--filter",
        "label=cctv.product=cctv",
        "--format",
        format,
    ])
    .await
    .unwrap_or_default();
    let other = running
        .lines()
        .filter_map(|l| l.split_once('\t'))
        .find(|(p, s)| *s == "api" && *p != host.project);
    if let Some((project, _)) = other {
        let p = problem("earlier_compose", "another copy is running").with("project", project);
        return blocking(
            "earlier",
            p,
            Some(format!("docker compose -p {project} down")),
        );
    }
    let secrets = format!("{}_secrets", host.project);
    match ask(&["volume", "inspect", &secrets]).await {
        Ok(_) => ok(
            "earlier",
            problem(
                "earlier_key",
                "the encryption key of an earlier installation is kept",
            ),
        ),
        Err(_) => ok(
            "earlier",
            problem("earlier_none", "no earlier installation"),
        ),
    }
}

fn read(p: impl AsRef<Path>) -> String {
    fs::read_to_string(p).unwrap_or_default().trim().to_owned()
}

fn camera(host: &Host) -> Check {
    let mut names = vec![];
    for e in fs::read_dir("/sys/class/video4linux")
        .into_iter()
        .flatten()
        .flatten()
    {
        // Further nodes of one camera carry metadata.
        if read(e.path().join("index")) == "0"
            && host.inside(Path::new("/dev")).join(e.file_name()).exists()
        {
            let name = read(e.path().join("name"));
            // UVC repeats the name: "GC21 Video: GC21 Video".
            names.push(
                name.split_once(": ")
                    .filter(|(a, b)| a == b)
                    .map_or(name.clone(), |(a, _)| a.to_owned()),
            );
        }
    }
    names.sort();
    match names.len() {
        0 => warning("camera", problem("camera_none", "no camera is connected")),
        n => ok(
            "camera",
            problem("camera_ok", "camera found")
                .with("names", names.join(", "))
                .with("count", n),
        ),
    }
}

fn encoder(host: &Host) -> Check {
    let driver = |name: &std::ffi::OsStr| {
        let link =
            fs::read_link(Path::new("/sys/class/drm").join(name).join("device/driver")).ok()?;
        Some(link.file_name()?.to_string_lossy().into_owned())
    };
    let nodes = fs::read_dir(host.inside(Path::new("/dev/dri")))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name());
    let drivers: Vec<_> = nodes
        .filter(|n| n.to_string_lossy().starts_with("renderD"))
        .filter_map(|n| driver(&n))
        .collect();
    // Drivers with VA-API encoding.
    match drivers
        .iter()
        .find(|d| ["amdgpu", "i915", "xe", "radeon"].contains(&d.as_str()))
    {
        Some(d) => ok(
            "encoder",
            problem("encoder_ok", "hardware encoder found").with("driver", d.as_str()),
        ),
        None => warning(
            "encoder",
            problem("encoder_none", "video is encoded by the processor"),
        ),
    }
}

fn memory() -> Check {
    let info = read("/proc/meminfo");
    let total = info
        .lines()
        .find_map(|l| {
            l.strip_prefix("MemTotal:")?
                .trim()
                .strip_suffix(" kB")?
                .parse::<u64>()
                .ok()
        })
        .unwrap_or(0)
        * 1024;
    let p = |code| problem(code, "memory").with("total", total);
    if total < 3 * GB {
        warning("memory", p("memory_little"))
    } else {
        ok("memory", p("memory_ok"))
    }
}

/// The first free port from `wanted` up.
pub fn free_port(wanted: u16) -> Option<u16> {
    (wanted..wanted.saturating_add(50)).find(|p| TcpListener::bind(("127.0.0.1", *p)).is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ports_move_up() {
        let busy = TcpListener::bind("127.0.0.1:0").unwrap();
        let p = busy.local_addr().unwrap().port();
        assert!(free_port(p).is_none_or(|q| q > p));
    }
}
