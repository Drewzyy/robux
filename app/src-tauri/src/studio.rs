//! Read-only views for the app: agent status, the vault, run details,
//! artifact previews, plus importing an existing game project.

use crate::{cost, pipeline, queue, runs};
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize)]
pub struct AgentStatus {
    pub name: String,
    pub role: String,
    pub description: String,
    pub model: String,
    pub output: Option<String>,
    pub sections: Vec<String>,
    /// idle | working | waiting (Andrew can act) | queued | paused | problem
    pub status: String,
    pub detail: String,
    pub last_run: Option<String>,
}

pub fn agent_statuses(root: &Path) -> Result<Vec<AgentStatus>, String> {
    let cfg = cost::load_agents(root)?;
    let all = runs::list(root)?; // newest first
    let items = queue::list(root)?;
    let mut out = vec![];
    const TEAM: [&str; 20] = ["lead", "pulse", "planner", "architect", "simulator", "merchant", "frame", "scenic", "modeler", "motion", "librarian", "builder", "crowd", "playtest", "tuner", "director", "release", "splash", "liveops", "producer"];
    let mut names: Vec<&String> = cfg.agents.keys().filter(|n| n.as_str() != "bridge-test" && n.as_str() != "assistant").collect();
    names.sort_by_key(|n| TEAM.iter().position(|t| t == n).unwrap_or(99));
    for name in names {
        let a = &cfg.agents[name];
        let mine: Vec<&runs::RunRequest> = all.iter().filter(|r| &r.agent == name).collect();
        // Only things Andrew can act on say they need him. Queued game jobs
        // are approved already (they wait their turn), and failed jobs are
        // retried or skipped by the team on their own.
        let newest = mine.first();
        let (status, detail) = if let Some(r) = mine.iter().find(|r| r.status == "running") {
            ("working", format!("working on {}", r.run_id))
        } else if let Some(r) = mine.iter().find(|r| r.status == "awaiting-approval") {
            ("waiting", format!("run {} waits for you to approve its cost", r.run_id))
        } else if items.iter().any(|i| i.status == "pending" && i.created_by == *name) {
            ("waiting", "its work waits in the review queue".to_string())
        } else if let Some(r) = mine.iter().find(|r| r.status == "approved") {
            ("queued", format!("job {} waits its turn (nothing for you to do)", r.run_id))
        } else if newest.map(|r| r.status == "paused").unwrap_or(false) {
            ("paused", newest.and_then(|r| r.error.clone()).unwrap_or_else(|| "paused; it continues by itself".into()))
        } else if let Some(r) = newest.filter(|r| r.status == "failed") {
            ("problem", format!("last job failed (the team retries or skips it by itself): {}", r.error.clone().unwrap_or_default().chars().take(120).collect::<String>()))
        } else if let Some(r) = mine.iter().find(|r| r.status == "done") {
            ("idle", format!("last job finished {}", r.finished_at.clone().unwrap_or_default().get(..16).unwrap_or("").replace('T', " ")))
        } else {
            ("idle", "no jobs yet".to_string())
        };
        out.push(AgentStatus {
            name: name.clone(),
            role: a.role.clone(),
            description: a.description.clone(),
            model: a.model.clone(),
            output: a.output.clone(),
            sections: a.allowed_sections.clone(),
            status: status.into(),
            detail,
            last_run: mine.first().map(|r| r.run_id.clone()),
        });
    }
    Ok(out)
}

#[derive(Debug, Clone, Serialize)]
pub struct VaultNote {
    pub path: String,
    pub title: String,
    pub description: String,
    pub status: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct VaultSection {
    pub name: String,
    pub notes: Vec<VaultNote>,
}

fn fm_field(text: &str, key: &str) -> String {
    text.lines()
        .skip(1)
        .take_while(|l| *l != "---")
        .find_map(|l| l.strip_prefix(&format!("{key}: ")).map(|s| s.to_string()))
        .unwrap_or_default()
}

pub fn vault(root: &Path) -> Result<Vec<VaultSection>, String> {
    let v = root.join("vault");
    let mut secs: Vec<PathBuf> = fs::read_dir(&v)
        .map_err(|e| e.to_string())?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir() && p.file_name().map(|n| n.to_string_lossy().chars().next().unwrap_or('.').is_ascii_digit()).unwrap_or(false))
        .collect();
    secs.sort();
    let mut out = vec![];
    for s in secs {
        let mut notes = vec![];
        let mut stack = vec![s.clone()];
        while let Some(d) = stack.pop() {
            for e in fs::read_dir(&d).map_err(|e| e.to_string())?.flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                } else if p.extension().and_then(|x| x.to_str()) == Some("md") {
                    let t = fs::read_to_string(&p).unwrap_or_default();
                    let title = t.lines().find(|l| l.starts_with("# ")).map(|l| l[2..].to_string()).unwrap_or_default();
                    notes.push(VaultNote {
                        path: p.strip_prefix(&v).map(|x| x.to_string_lossy().replace('\\', "/")).unwrap_or_default(),
                        title,
                        description: fm_field(&t, "description"),
                        status: fm_field(&t, "status"),
                    });
                }
            }
        }
        notes.sort_by(|a, b| (a.path.ends_with("index.md") as u8).cmp(&(b.path.ends_with("index.md") as u8)).reverse().then(a.path.cmp(&b.path)));
        out.push(VaultSection { name: s.file_name().unwrap().to_string_lossy().to_string(), notes });
    }
    Ok(out)
}

pub fn vault_note(root: &Path, rel: &str) -> Result<String, String> {
    if !crate::paths::safe_rel(rel) || !rel.ends_with(".md") {
        return Err("not a vault note".into());
    }
    fs::read_to_string(root.join("vault").join(rel)).map_err(|e| e.to_string())
}

#[derive(Debug, Clone, Serialize)]
pub struct Step {
    pub agent: String,
    pub run_id: String,
    pub status: String,
    pub output: Option<String>,
    pub estimate_usd: f64,
    pub cap_usd: f64,
    pub actual_usd: Option<f64>,
    pub gate: Option<queue::Gate>,
    pub loaded: Vec<String>,
    /// What the agent said at the end of its run (first 1,500 characters).
    pub result_text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub elapsed_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turns: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn_limit: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stop_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The process finished but the work did not pass its check.
    pub gate_failed: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct RunDetail {
    pub id: String,
    pub kind: String, // pipeline | run
    pub title: String,
    pub status: String,
    pub created_at: String,
    pub estimate_usd: f64,
    pub cap_usd: f64,
    pub actual_usd: Option<f64>,
    pub queue_item: Option<String>,
    pub steps: Vec<Step>,
    /// When paused work continues by itself.
    pub resume_at: Option<String>,
    /// Why a pipeline stopped early, in plain words.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stopped_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RunSummary {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub status: String,
    pub created_at: String,
    pub estimate_usd: f64,
    pub actual_usd: Option<f64>,
}

fn loaded(root: &Path, run_id: &str) -> Vec<String> {
    let p = root.join("runs").join(run_id).join("loads.jsonl");
    fs::read_to_string(p)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .filter(|v| v.get("tool").and_then(|t| t.as_str()) == Some("Read"))
        .filter_map(|v| v.get("target").and_then(|t| t.as_str()).map(|s| s.to_string()))
        .collect()
}

fn step_for(root: &Path, r: &runs::RunRequest, gate: Option<queue::Gate>, output: Option<String>) -> Step {
    let output = output.and_then(|o| {
        let rel = format!("runs/{}/{}", r.run_id, o);
        root.join(&rel).is_file().then_some(rel)
    });
    let usage = r.usage.clone();
    let from_usage = |k: &str| usage.as_ref().and_then(|u| u.get(k)).and_then(|v| v.as_u64());
    let elapsed_ms = from_usage("duration_ms").or_else(|| {
        let a = chrono::DateTime::parse_from_rfc3339(r.approved_at.as_deref()?).ok()?;
        let b = chrono::DateTime::parse_from_rfc3339(r.finished_at.as_deref()?).ok()?;
        u64::try_from((b - a).num_milliseconds()).ok()
    });
    let gate_failed = r.status != "running" && r.status != "approved" && r.status != "paused" && r.status != "cancelled" && gate.as_ref().map(|g| !g.passed).unwrap_or(false);
    Step {
        turns: from_usage("turns"),
        turn_limit: r.turn_limit,
        stop_reason: r.stop_reason.clone(),
        error: r.error.clone(),
        elapsed_ms,
        usage,
        gate_failed,
        agent: r.agent.clone(),
        run_id: r.run_id.clone(),
        status: r.status.clone(),
        output,
        estimate_usd: r.estimate.expected_usd,
        cap_usd: r.estimate.cap_usd,
        actual_usd: r.actual_cost_usd,
        gate,
        loaded: loaded(root, &r.run_id),
        result_text: r.result_text.as_ref().map(|t| t.chars().take(1500).collect()),
    }
}

/// Pipelines and standalone runs, newest first (stage runs are folded into
/// their pipeline). Cancelled estimates are left out.
/// What a run was asked, without the context the app adds (a recovered
/// chat carries the earlier conversation before "Andrew's new message:").
fn short_prompt(p: &str) -> String {
    let p = p.rsplit("Andrew's new message:\n").next().unwrap_or(p).trim();
    p.chars().take(90).collect()
}

pub fn run_list(root: &Path) -> Result<Vec<RunSummary>, String> {
    let mut out: Vec<RunSummary> = pipeline::list(root)
        .into_iter()
        .filter(|p| p.status != "cancelled")
        .map(|p| RunSummary {
            id: p.pipeline_id.clone(),
            kind: "pipeline".into(),
            title: format!("{}: {}", p.pipeline, p.input.chars().take(90).collect::<String>()),
            status: p.status.clone(),
            created_at: p.created_at.clone(),
            estimate_usd: p.expected_usd,
            actual_usd: p.actual_cost_usd,
        })
        .collect();
    for r in runs::list(root)? {
        if r.pipeline_id.is_some() || r.status == "cancelled" {
            continue;
        }
        out.push(RunSummary {
            id: r.run_id.clone(),
            kind: "run".into(),
            title: format!("{}: {}", r.agent, short_prompt(&r.prompt)),
            status: r.status.clone(),
            created_at: r.created_at.clone(),
            estimate_usd: r.estimate.expected_usd,
            actual_usd: r.actual_cost_usd,
        });
    }
    out.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    Ok(out)
}

pub fn run_detail(root: &Path, id: &str) -> Result<RunDetail, String> {
    let agents = cost::load_agents(root)?;
    if root.join("runs").join(id).join("pipeline.json").is_file() {
        let p = pipeline::load(root, id)?;
        let steps = p
            .stages
            .iter()
            .filter_map(|s| runs::load(root, &s.run_id).ok().map(|r| step_for(root, &r, s.gate.clone(), Some(s.output.clone()))))
            .collect();
        return Ok(RunDetail {
            id: id.into(),
            kind: "pipeline".into(),
            title: format!("{}: {}", p.pipeline, p.input),
            status: p.status,
            created_at: p.created_at,
            estimate_usd: p.expected_usd,
            cap_usd: p.cap_usd,
            actual_usd: p.actual_cost_usd,
            queue_item: p.queue_item,
            resume_at: p.stages.iter().filter_map(|s| runs::load(root, &s.run_id).ok()).find_map(|r| r.resume_at),
            stopped_reason: p.stopped_reason,
            steps,
        });
    }
    let r = runs::load(root, id)?;
    let qid = format!("q-{id}");
    let item = queue::get(root, &qid).ok();
    let output = agents.agents.get(&r.agent).and_then(|a| a.output.clone());
    Ok(RunDetail {
        id: id.into(),
        kind: "run".into(),
        title: format!("{}: {}", r.agent, r.prompt),
        status: r.status.clone(),
        created_at: r.created_at.clone(),
        estimate_usd: r.estimate.expected_usd,
        cap_usd: r.estimate.cap_usd,
        actual_usd: r.actual_cost_usd,
        queue_item: item.as_ref().map(|i| i.id.clone()),
        resume_at: r.resume_at.clone(),
        stopped_reason: None,
        steps: vec![step_for(root, &r, item.map(|i| i.gate), output)],
    })
}

/// Read a studio file for preview, only from runs/ or projects/.
pub fn read_artifact(root: &Path, rel: &str) -> Result<Vec<u8>, String> {
    if rel.contains("..") || !(rel.starts_with("runs/") || rel.starts_with("projects/")) {
        return Err("only files under runs/ or projects/ can be opened".into());
    }
    fs::read(root.join(rel)).map_err(|e| e.to_string())
}

/// Save a PNG exported in the app next to its SVG source.
pub fn save_export(root: &Path, svg_rel: &str, png: &[u8]) -> Result<String, String> {
    if svg_rel.contains("..") || !svg_rel.starts_with("runs/") || !svg_rel.ends_with(".svg") {
        return Err("exports only next to an SVG under runs/".into());
    }
    if png.len() < 8 || &png[..8] != b"\x89PNG\r\n\x1a\n" {
        return Err("not a PNG".into());
    }
    let out = svg_rel.trim_end_matches(".svg").to_string() + ".png";
    fs::write(root.join(&out), png).map_err(|e| e.to_string())?;
    Ok(out)
}

/// Copy an existing Rojo game (for example ~/workspace/roblox-games/sky-tower-obby)
/// into projects/<name>/ so agents can work on it. Skips .git, node_modules,
/// Packages, and build output. Never overwrites an existing project.
pub fn import_project(root: &Path, src: &str) -> Result<String, String> {
    let src = if let Some(rest) = src.strip_prefix("~/") {
        crate::paths::home().unwrap_or_default().join(rest)
    } else {
        PathBuf::from(src)
    };
    if !src.join("default.project.json").is_file() {
        return Err(format!("{} has no default.project.json; is it a Rojo project?", src.display()));
    }
    let name: String = src
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' })
        .collect();
    if name.is_empty() {
        return Err("could not name the project".into());
    }
    let dest = root.join("projects").join(&name);
    if dest.exists() {
        return Err(format!("projects/{name} already exists; remove it first if you want a fresh copy"));
    }
    let mut copied = 0usize;
    copy_dir(&src, &dest, &mut copied)?;
    Ok(format!("Imported {copied} files to projects/{name}"))
}

fn copy_dir(src: &Path, dst: &Path, n: &mut usize) -> Result<(), String> {
    fs::create_dir_all(dst).map_err(|e| e.to_string())?;
    for e in fs::read_dir(src).map_err(|e| e.to_string())?.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if [".git", "node_modules", "Packages", "ServerPackages", "build", ".DS_Store"].contains(&name.as_str()) || name.ends_with(".rbxl") || name.ends_with(".rbxlx") {
            continue;
        }
        let p = e.path();
        let ft = e.file_type().map_err(|e| e.to_string())?;
        if ft.is_symlink() {
            continue;
        }
        if ft.is_dir() {
            copy_dir(&p, &dst.join(&name), n)?;
        } else {
            fs::copy(&p, dst.join(&name)).map_err(|e| e.to_string())?;
            *n += 1;
        }
    }
    Ok(())
}

/// For SVG previews: replace relative `href="...png|jpg"` image links with
/// data URIs so the comp shows (and exports) with the real game captures.
/// Only files inside the studio folder are inlined.
pub fn inline_svg_images(root: &Path, svg_rel: &str, svg: &str) -> String {
    use base64::Engine;
    let base = root.join(svg_rel).parent().map(|p| p.to_path_buf()).unwrap_or_default();
    let root_c = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let mut out = String::with_capacity(svg.len());
    let mut rest = svg;
    while let Some(i) = rest.find("href=\"") {
        let (head, tail) = rest.split_at(i + 6);
        out.push_str(head);
        let end = tail.find('"').unwrap_or(0);
        let href = &tail[..end];
        let lower = href.to_lowercase();
        let is_img = lower.ends_with(".png") || lower.ends_with(".jpg") || lower.ends_with(".jpeg");
        let mut replaced = None;
        if is_img && !href.starts_with("data:") && !href.starts_with("http") {
            if let Ok(full) = base.join(href).canonicalize() {
                if full.starts_with(&root_c) {
                    if let Ok(bytes) = fs::read(&full) {
                        let mime = if lower.ends_with(".png") { "image/png" } else { "image/jpeg" };
                        replaced = Some(format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes)));
                    }
                }
            }
        }
        out.push_str(replaced.as_deref().unwrap_or(href));
        rest = &tail[end..];
    }
    out.push_str(rest);
    out
}

fn sounds_path(root: &Path, project: &str) -> Result<PathBuf, String> {
    let ok = project.starts_with("projects/") && !project.contains("..") && project[9..].chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if !ok {
        return Err("project must look like projects/<name>".into());
    }
    Ok(root.join(project).join("sounds.json"))
}

/// The ForgeGUI sound request sheet for a project.
pub fn sounds_get(root: &Path, project: &str) -> Result<serde_json::Value, String> {
    let p = sounds_path(root, project)?;
    let t = fs::read_to_string(&p).map_err(|e| format!("{}: {e}", p.display()))?;
    serde_json::from_str(&t).map_err(|e| e.to_string())
}

/// Andrew pastes the Roblox asset ID (and license) for one sound after
/// generating and uploading it. Only `rbxassetid://<digits>` is accepted;
/// an empty value clears the ID.
pub fn sounds_set_asset(root: &Path, project: &str, id: &str, asset_id: &str, license: &str) -> Result<serde_json::Value, String> {
    let asset = asset_id.trim();
    let asset = if asset.chars().all(|c| c.is_ascii_digit()) && !asset.is_empty() { format!("rbxassetid://{asset}") } else { asset.to_string() };
    if !asset.is_empty() {
        let digits = asset.strip_prefix("rbxassetid://").unwrap_or("");
        if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit()) {
            return Err("asset ID must be rbxassetid://<number> or just the number".into());
        }
    }
    let p = sounds_path(root, project)?;
    let mut v = sounds_get(root, project)?;
    let list = v.get_mut("sounds").and_then(|x| x.as_array_mut()).ok_or("sounds.json has no sounds list")?;
    let entry = list
        .iter_mut()
        .find(|e| e.get("id").and_then(|x| x.as_str()) == Some(id))
        .ok_or_else(|| format!("no sound with id {id}"))?;
    entry["asset_id"] = if asset.is_empty() { serde_json::Value::Null } else { serde_json::Value::String(asset) };
    entry["license"] = if license.trim().is_empty() { serde_json::Value::Null } else { serde_json::Value::String(license.trim().to_string()) };
    let tmp = p.with_extension("json.tmp");
    fs::write(&tmp, serde_json::to_string_pretty(&v).map_err(|e| e.to_string())? + "\n").map_err(|e| e.to_string())?;
    fs::rename(&tmp, &p).map_err(|e| e.to_string())?;
    Ok(v)
}

/// The studio template bundled inside the downloaded app (vault, agents,
/// pipelines, prices), made by the release build.
pub fn bundled_template() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
    let dir = exe.parent()?;
    [dir.join("../Resources/studio-template.tar.gz"), dir.join("studio-template.tar.gz")].into_iter().find(|t| t.is_file())
}

/// After an update, the first launch of the new build refreshes the vault and
/// agents from the template it carries (the old copy is backed up). The tag
/// of the build that last did this is kept in studio/.release.
pub fn sync_release(root: &Path) -> Option<String> {
    let tag = crate::update::release_tag()?;
    let stamp = root.join("studio/.release");
    // Agents missing (deleted or moved by mistake): restore them now, even
    // when this build already refreshed the vault once.
    let agents_ok = fs::read_dir(root.join("vault/.claude/agents")).map(|d| d.flatten().any(|e| e.path().extension().map(|x| x == "md").unwrap_or(false))).unwrap_or(false)
        && root.join("studio/agents.json").is_file();
    if agents_ok && fs::read_to_string(&stamp).map(|t| t.trim() == tag).unwrap_or(false) {
        return None;
    }
    let t = bundled_template()?;
    let msg = refresh_from_template(root, &t).ok()?;
    let _ = fs::write(&stamp, tag);
    Some(msg)
}

/// First launch of a downloaded app: unpack the studio into ~/BrewixGames.
/// Does nothing when a studio folder already exists or this is a dev build.
pub fn ensure_studio() -> Result<Option<PathBuf>, String> {
    if crate::paths::studio_root().is_ok() {
        return Ok(None);
    }
    // Lost track of it (settings reset or folder moved)? Find it before
    // ever making a new, empty one.
    if crate::locate::auto_heal().is_some() {
        return Ok(None);
    }
    let Some(t) = bundled_template() else { return Ok(None) };
    let home = crate::paths::home().ok_or("no home folder")?;
    let dest = home.join("BrewixGames");
    fs::create_dir_all(&dest).map_err(|e| e.to_string())?;
    untar(&t, &dest)?;
    for d in ["runs", "projects", "queue/items"] {
        fs::create_dir_all(dest.join(d)).map_err(|e| e.to_string())?;
    }
    if let Some(tag) = crate::update::release_tag() {
        let _ = fs::write(dest.join("studio/.release"), tag);
    }
    Ok(Some(dest))
}

fn untar(archive: &Path, dest: &Path) -> Result<(), String> {
    let st = crate::paths::command("tar")
        .arg("-xzf")
        .arg(archive)
        .arg("-C")
        .arg(dest)
        .status()
        .map_err(|e| format!("tar: {e}"))?;
    if !st.success() {
        return Err(format!("could not unpack {}", archive.display()));
    }
    Ok(())
}

/// After an app update: refresh the vault and studio config from the new
/// app's template. Your runs, projects, review queue and settings are never
/// touched. The old vault and config are kept in backups/<time>.tar.gz.
pub fn refresh_from_template(root: &Path, template: &Path) -> Result<String, String> {
    let backups = root.join("backups");
    fs::create_dir_all(&backups).map_err(|e| e.to_string())?;
    let stamp = chrono::Utc::now().format("%Y%m%d-%H%M%S").to_string();
    let bk = backups.join(format!("before-update-{stamp}.tar.gz"));
    let st = crate::paths::command("tar")
        .arg("-czf")
        .arg(&bk)
        .arg("-C")
        .arg(root)
        .args(["vault", "studio"])
        .status()
        .map_err(|e| e.to_string())?;
    if !st.success() {
        return Err("could not back up the vault before updating".into());
    }
    let tmp = std::env::temp_dir().join(format!("brewix-template-{stamp}"));
    fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    untar(template, &tmp)?;
    // Things the app and Andrew add inside the vault survive updates: game
    // memory and references, downloaded textures, Obsidian's own settings.
    const KEEP: [&str; 4] = ["19-Project-Memory", "10-Art-Environment/textures", "attachments/game-refs", ".obsidian"];
    let kept = tmp.join("kept");
    for k in KEEP {
        let from = root.join("vault").join(k);
        if from.is_dir() {
            let mut n = 0;
            copy_dir_all(&from, &kept.join(k), &mut n)?;
        }
    }
    // All or nothing: copy the new folders next to the old ones first, then
    // swap them in; if anything fails, the old folders stay as they were.
    let dirs: Vec<&str> = ["vault", "studio"].into_iter().filter(|d| tmp.join(d).is_dir()).collect();
    for d in &dirs {
        let staged = root.join(format!("{d}.new"));
        let _ = fs::remove_dir_all(&staged);
        let mut n = 0;
        if let Err(e) = copy_dir_all(&tmp.join(d), &staged, &mut n) {
            for d2 in &dirs {
                let _ = fs::remove_dir_all(root.join(format!("{d2}.new")));
            }
            let _ = fs::remove_dir_all(&tmp);
            return Err(format!("could not stage the update ({e}); nothing was changed"));
        }
    }
    let mut swapped: Vec<&str> = vec![];
    for d in &dirs {
        let (cur, old, new) = (root.join(d), root.join(format!("{d}.old")), root.join(format!("{d}.new")));
        let _ = fs::remove_dir_all(&old);
        let moved_old = !cur.exists() || fs::rename(&cur, &old).is_ok();
        if !moved_old || fs::rename(&new, &cur).is_err() {
            // Undo: put back every folder already swapped, and this one.
            if moved_old && old.exists() && !cur.exists() {
                let _ = fs::rename(&old, &cur);
            }
            for s2 in &swapped {
                let _ = fs::remove_dir_all(root.join(s2));
                let _ = fs::rename(root.join(format!("{s2}.old")), root.join(s2));
            }
            for d2 in &dirs {
                let _ = fs::remove_dir_all(root.join(format!("{d2}.new")));
            }
            let _ = fs::remove_dir_all(&tmp);
            return Err(format!("could not swap in the new {d} (is a file in it open, for example in Obsidian?); nothing was changed, it will try again next start"));
        }
        swapped.push(d);
    }
    for d in &dirs {
        let _ = fs::remove_dir_all(root.join(format!("{d}.old")));
    }
    for k in KEEP {
        if kept.join(k).is_dir() {
            let mut n = 0;
            copy_dir_all(&kept.join(k), &root.join("vault").join(k), &mut n)?; // Andrew's copy wins
        }
    }
    let _ = fs::remove_dir_all(&tmp);
    Ok(format!("Vault and agents updated. Previous copy saved to backups/{}", bk.file_name().unwrap().to_string_lossy()))
}

fn copy_dir_all(src: &Path, dst: &Path, n: &mut usize) -> Result<(), String> {
    fs::create_dir_all(dst).map_err(|e| e.to_string())?;
    for e in fs::read_dir(src).map_err(|e| e.to_string())?.flatten() {
        let p = e.path();
        let to = dst.join(e.file_name());
        if p.is_dir() {
            copy_dir_all(&p, &to, n)?;
        } else {
            fs::copy(&p, &to).map_err(|e| e.to_string())?;
            *n += 1;
        }
    }
    Ok(())
}

/// Build the game into a place file and open it in Roblox Studio (the
/// system's handler for .rbxl). Changes made in Studio stay in that file.
pub fn open_in_studio(root: &Path, project: &str) -> Result<String, String> {
    project_ok(root, project)?;
    let place = crate::gates::build_place(root, project)?;
    let st = if cfg!(target_os = "macos") {
        crate::paths::command("open").arg(&place).status()
    } else if cfg!(windows) {
        crate::paths::command("cmd").args(["/C", "start", ""]).arg(&place).status()
    } else {
        crate::paths::command("xdg-open").arg(&place).status()
    };
    match st {
        Ok(s) if s.success() => Ok(place.display().to_string()),
        _ => Err(format!("Built {} but could not open it. Install Roblox Studio, then open that file.", place.display())),
    }
}

/// Use a different studio folder. If `dest` already holds a studio, switch to
/// it. If it is new or empty, copy the current studio there first (the old
/// copy is kept). Returns the folder now in use.
pub fn move_studio(current: &Path, dest: &str) -> Result<String, String> {
    let dest = crate::paths::expand_home(dest.trim());
    if dest.as_os_str().is_empty() || !dest.is_absolute() {
        return Err("Type a full folder path, for example ~/Documents/BrewixGames.".into());
    }
    let marker = dest.join("studio/agents.json");
    let existed = marker.is_file();
    if !existed {
        if dest.starts_with(current) {
            return Err("Choose a folder outside the current studio folder.".into());
        }
        if dest.is_dir() && fs::read_dir(&dest).map(|mut r| r.next().is_some()).unwrap_or(false) {
            return Err(format!("{} is not empty. Choose a new or empty folder.", dest.display()));
        }
        // Copy into a temporary folder and rename it only when complete, so a
        // failed copy is never mistaken for a finished studio.
        let final_dest = dest.clone();
        let dest = final_dest.with_file_name(format!("{}.copying", final_dest.file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or_default()));
        let _ = fs::remove_dir_all(&dest);
        fs::create_dir_all(&dest).map_err(|e| format!("could not create {}: {e}", dest.display()))?;
        let copy = (|| -> Result<(), String> {
        for entry in fs::read_dir(current).map_err(|e| e.to_string())?.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if [".git", ".cache", "target", "node_modules", "app"].contains(&name.as_str()) {
                continue;
            }
            let p = entry.path();
            if p.is_dir() {
                let mut n = 0;
                copy_dir_all(&p, &dest.join(&name), &mut n)?;
            } else {
                fs::copy(&p, dest.join(&name)).map_err(|e| e.to_string())?;
            }
        }
        Ok(())
        })();
        if let Err(e) = copy.and_then(|_| if dest.join("studio/agents.json").is_file() { Ok(()) } else { Err("the copy is incomplete".into()) }) {
            let _ = fs::remove_dir_all(&dest);
            return Err(format!("The copy did not finish ({e}); the old folder is still in use and nothing changed."));
        }
        let _ = fs::remove_dir(&final_dest); // empty folder made by the user, if any
        fs::rename(&dest, &final_dest).map_err(|e| {
            let _ = fs::remove_dir_all(&dest);
            format!("could not finish the move ({e}); the old folder is still in use")
        })?;
    }
    let mut s = crate::settings::load();
    s.studio_root = dest.display().to_string();
    crate::settings::save(&s)?;
    Ok(if existed {
        format!("Switched to the studio in {}.", dest.display())
    } else {
        format!("Copied your studio to {} and switched to it. The old folder was kept; delete it when you are happy.", dest.display())
    })
}

/// The newest trend-scan pitches (Pulse runs that wrote pitches.json).
pub fn latest_pitches(root: &Path) -> serde_json::Value {
    for r in runs::list(root).unwrap_or_default() {
        if r.agent != "pulse" || r.status != "done" {
            continue;
        }
        let f = root.join("runs").join(&r.run_id).join("pitches.json");
        if let Some(mut v) = fs::read_to_string(&f).ok().and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok()) {
            v["run_id"] = serde_json::json!(r.run_id);
            v["at"] = serde_json::json!(r.finished_at);
            return v;
        }
    }
    serde_json::Value::Null
}

fn project_ok(root: &Path, project: &str) -> Result<PathBuf, String> {
    let ok = project.starts_with("projects/") && !project.contains("..") && project.len() > 9 && project[9..].chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if !ok || !root.join(project).is_dir() {
        return Err("choose a project first".into());
    }
    Ok(root.join(project))
}

/// Runs by one agent whose instruction mentions this project, newest first.
fn agent_runs_for(root: &Path, agent: &str, project: &str) -> Vec<runs::RunRequest> {
    runs::list(root)
        .unwrap_or_default()
        .into_iter()
        .filter(|r| r.agent == agent && r.status == "done" && r.prompt.contains(project))
        .collect()
}

/// Player simulations for a project, newest first.
pub fn simulations(root: &Path, project: &str) -> Result<Vec<serde_json::Value>, String> {
    project_ok(root, project)?;
    let mut out = vec![];
    for r in agent_runs_for(root, "simulator", project) {
        let f = root.join("runs").join(&r.run_id).join("simulation.json");
        if let Some(mut v) = fs::read_to_string(&f).ok().and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok()) {
            v["run_id"] = serde_json::json!(r.run_id);
            v["at"] = serde_json::json!(r.finished_at);
            v["cost_usd"] = serde_json::json!(r.actual_cost_usd);
            out.push(v);
        }
    }
    Ok(out)
}

/// The newest thumbnail set for a project, each comp with its rule score.
pub fn thumbnails(root: &Path, project: &str) -> Result<serde_json::Value, String> {
    let pdir = project_ok(root, project)?;
    let mut shots: Vec<String> = fs::read_dir(pdir.join("screenshots"))
        .map(|rd| rd.flatten().map(|e| e.file_name().to_string_lossy().to_string()).filter(|n| n.ends_with(".png") || n.ends_with(".jpg") || n.ends_with(".jpeg")).collect())
        .unwrap_or_default();
    shots.sort();
    let mut thumbs = vec![];
    let mut run = serde_json::Value::Null;
    if let Some(r) = agent_runs_for(root, "splash", project).into_iter().next() {
        let dir = root.join("runs").join(&r.run_id).join("thumbnails");
        let mut files: Vec<PathBuf> = fs::read_dir(&dir).map(|rd| rd.flatten().map(|e| e.path()).filter(|p| p.extension().and_then(|x| x.to_str()) == Some("svg")).collect()).unwrap_or_default();
        files.sort();
        for f in files {
            let name = f.file_name().unwrap().to_string_lossy().to_string();
            let mut v = crate::gates::thumb_score(&f);
            v["path"] = serde_json::json!(format!("runs/{}/thumbnails/{}", r.run_id, name));
            v["name"] = serde_json::json!(name);
            v["icon"] = serde_json::json!(name == "icon.svg");
            thumbs.push(v);
        }
        thumbs.sort_by(|a, b| b["score"].as_u64().cmp(&a["score"].as_u64()));
        run = serde_json::json!({"run_id": r.run_id, "at": r.finished_at, "cost_usd": r.actual_cost_usd});
    }
    Ok(serde_json::json!({"screenshots": shots, "thumbnails": thumbs, "run": run}))
}

/// Copy a screenshot of the real game into projects/<game>/screenshots/ so
/// thumbnails can use the game's own visuals.
pub fn add_screenshot(root: &Path, project: &str, src: &str) -> Result<String, String> {
    let pdir = project_ok(root, project)?;
    let src = if let Some(rest) = src.trim().strip_prefix("~/") { crate::paths::home().unwrap_or_default().join(rest) } else { PathBuf::from(src.trim()) };
    let name = src.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let lower = name.to_lowercase();
    if !(lower.ends_with(".png") || lower.ends_with(".jpg") || lower.ends_with(".jpeg")) {
        return Err("choose a .png or .jpg screenshot".into());
    }
    let bytes = fs::read(&src).map_err(|e| format!("{}: {e}", src.display()))?;
    let is_png = bytes.starts_with(b"\x89PNG");
    let is_jpg = bytes.starts_with(&[0xFF, 0xD8]);
    if !(is_png || is_jpg) {
        return Err("that file is not a PNG or JPG image".into());
    }
    let safe: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' { c } else { '-' }).collect();
    let dir = pdir.join("screenshots");
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    fs::write(dir.join(&safe), bytes).map_err(|e| e.to_string())?;
    Ok(format!("Added {safe}"))
}

/// Record "request changes" on a queue item and return what to run again:
/// the same agent or pipeline, with the original instruction plus Andrew's
/// note. Nothing starts here; the Runs page shows the cost for approval.
pub fn request_changes(root: &Path, id: &str, note: &str) -> Result<serde_json::Value, String> {
    let item = crate::queue::get(root, id)?;
    let run_id = item.run_id.clone().ok_or("this item has no run to redo")?;
    let item = crate::queue::decide(root, id, "changes_requested", note)?;
    let ask = format!(
        "\n\nAndrew reviewed the last attempt (queue item {}, run {run_id}) and asked for these changes:\n{}\nRead that run's output first, keep what worked, and fix exactly this.",
        item.id,
        note.trim()
    );
    let dir = root.join("runs").join(&run_id);
    let read = |f: &str| fs::read_to_string(dir.join(f)).ok().and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok());
    if let Some(p) = read("pipeline.json") {
        let s = |k: &str| p.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
        return Ok(serde_json::json!({"mode": "pipeline", "pipeline": s("pipeline"), "project": s("project"), "prompt": s("input") + &ask}));
    }
    if let Some(r) = read("request.json") {
        let s = |k: &str| r.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
        return Ok(serde_json::json!({"mode": "agent", "agent": s("agent"), "project": "", "prompt": s("prompt") + &ask}));
    }
    Err(format!("could not find run {run_id} to redo"))
}

#[cfg(test)]
mod move_tests {
    use super::*;

    #[test]
    fn studio_moves_and_switches() {
        let base = std::env::temp_dir().join(format!("brewix-move-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let cur = base.join("old");
        fs::create_dir_all(cur.join("studio")).unwrap();
        fs::write(cur.join("studio/agents.json"), "{}").unwrap();
        fs::create_dir_all(cur.join("projects/g/src")).unwrap();
        fs::write(cur.join("projects/g/src/a.luau"), "x").unwrap();
        fs::create_dir_all(cur.join(".cache")).unwrap();
        std::env::set_var("ROBUX_CONFIG_DIR", base.join("cfg"));
        let dest = base.join("new");
        let got = move_studio(&cur, dest.to_str().unwrap()).unwrap();
        assert!(got.contains("Copied your studio to"), "{got}");
        assert!(dest.join("studio/agents.json").is_file());
        assert!(dest.join("projects/g/src/a.luau").is_file());
        assert!(!dest.join(".cache").exists());
        assert!(cur.join("studio/agents.json").is_file(), "old copy kept");
        assert_eq!(crate::settings::load().studio_root, dest.display().to_string());
        // a non-empty folder that is not a studio is refused
        fs::create_dir_all(base.join("busy")).unwrap();
        fs::write(base.join("busy/x.txt"), "x").unwrap();
        assert!(move_studio(&cur, base.join("busy").to_str().unwrap()).is_err());
        let _ = fs::remove_dir_all(&base);
    }
}

#[cfg(test)]
mod update_keeps_tests {
    use super::*;
    #[test]
    fn update_keeps_game_memory_textures_and_obsidian() {
        let d = std::env::temp_dir().join(format!("upd-t-{}", std::process::id()));
        let root = d.join("studio");
        for f in ["vault/02-Game-Design/a.md", "vault/19-Project-Memory/my-game-references.md", "vault/10-Art-Environment/textures/wood/x/color.jpg", "vault/.obsidian/workspace.json", "studio/agents.json"] {
            let p = root.join(f);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(&p, "mine").unwrap();
        }
        let t = d.join("t");
        fs::create_dir_all(t.join("vault/02-Game-Design")).unwrap();
        fs::create_dir_all(t.join("studio")).unwrap();
        fs::write(t.join("vault/02-Game-Design/a.md"), "new").unwrap();
        fs::write(t.join("studio/agents.json"), "new").unwrap();
        let tar = d.join("template.tar.gz");
        assert!(crate::paths::command("tar").arg("-czf").arg(&tar).arg("-C").arg(&t).args(["vault", "studio"]).status().unwrap().success());
        refresh_from_template(&root, &tar).unwrap();
        assert_eq!(fs::read_to_string(root.join("vault/02-Game-Design/a.md")).unwrap(), "new");
        for f in ["vault/19-Project-Memory/my-game-references.md", "vault/10-Art-Environment/textures/wood/x/color.jpg", "vault/.obsidian/workspace.json"] {
            assert_eq!(fs::read_to_string(root.join(f)).unwrap(), "mine", "{f}");
        }
        let _ = fs::remove_dir_all(&d);
    }
}

#[cfg(test)]
mod step_fields_tests {
    use super::*;

    #[test]
    fn a_step_carries_usage_stop_reason_and_a_failed_gate() {
        let r: runs::RunRequest = serde_json::from_value(serde_json::json!({
            "run_id": "r1", "agent": "architect", "prompt": "p", "status": "done", "created_at": "2026-01-01T00:00:00Z",
            "estimate": {"agent":"architect","model":"m","low_usd":0.1,"expected_usd":0.2,"high_usd":0.3,"cap_usd":1.0,
                "cache_write_tokens":0,"cache_read_tokens":0,"output_tokens":0,"assumptions":[],"pricing_checked":"","subscription_note":""},
            "stop_reason": "max_turns", "turn_limit": 40,
            "usage": {"turns": 40, "duration_ms": 61000}, "error": "ran out of turns"
        })).unwrap();
        let gate = queue::Gate { passed: false, checks: vec![] };
        let s = step_for(Path::new("/nonexistent"), &r, Some(gate), None);
        assert_eq!((s.elapsed_ms, s.turns, s.turn_limit), (Some(61000), Some(40), Some(40)));
        assert_eq!(s.stop_reason.as_deref(), Some("max_turns"));
        assert_eq!(s.error.as_deref(), Some("ran out of turns"));
        assert!(s.gate_failed);
        let j = serde_json::to_value(&s).unwrap();
        assert_eq!(j["gate_failed"], true);
        assert_eq!(j["usage"]["turns"], 40);
    }
}
