use crate::instance::write_executable;
use crate::target::home_dir;
use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

const OPENCODE: &str = r#"#!/bin/sh
if [ "$#" = 1 ] && [ "$1" = models ]; then
    printf '%s\n' sample/atlas sample/atlas-mini sample/orbit
elif [ "$#" = 2 ] && [ "$1" = debug ] && [ "$2" = agents ]; then
    cat <<'JSON'
[
  {"id":"sample-builder","name":"Sample Builder","mode":"primary","description":"Implements changes"},
  {"id":"sample-reviewer","name":"Sample Reviewer","mode":"primary","description":"Reviews changes"}
]
JSON
else
    echo 'herdr-ctrl fixtures only support opencode models and opencode debug agents' >&2
    exit 2
fi
"#;

pub fn seed(dir: &Path, env: &mut Vec<(String, String)>) -> Result<()> {
    let bin = dir.join("bin");
    write_executable(&bin.join("opencode"), OPENCODE)?;
    put_core_in_fixture_path(&dir.join("home/settings.json"), &bin)?;

    let curator = dir.join("state/opencode/skill-curator");
    let proposals = curator.join("proposals");
    let root = dir.join("jskills");
    fs::create_dir_all(&proposals)?;
    for (skill, old, rule, confidence) in [
        ("sample-release", "Check the build.", "Check the release build before publishing.", "high"),
        ("sample-review", "Report failures.", "Include the failing command in the review.", "medium"),
    ] {
        let id = format!("prop_{skill}");
        let relative = format!("skills/{skill}/SKILL.md");
        let target = root.join(&relative);
        fs::create_dir_all(target.parent().unwrap())?;
        fs::write(&target, format!("{old}\n"))?;
        let proposal = json!({
            "version": 1, "id": id, "status": "pending", "createdAt": "2026-01-01T12:00:00Z",
            "sessionID": format!("ses_{skill}"), "sessionTitle": format!("Review {skill}"),
            "sessionDirectory": root, "skill": skill, "origin": "own", "action": "edit",
            "proof": "verified", "confidence": confidence, "rule": rule, "evidence": [],
            "target": target, "relativeTarget": relative, "old": old, "new": rule,
            "diff": format!("--- a/{relative}\n+++ b/{relative}\n@@ -1 +1 @@\n-{old}\n+{rule}\n"),
        });
        fs::write(proposals.join(format!("{id}.json")), serde_json::to_vec(&proposal)?)?;
    }
    env.push(("SKILL_CURATOR_STATE_DIR".into(), curator.display().to_string()));
    env.push(("JSKILLS_ROOT".into(), root.display().to_string()));
    Ok(())
}

fn put_core_in_fixture_path(settings: &Path, bin: &Path) -> Result<()> {
    let mut config: Value = if settings.exists() {
        serde_json::from_slice(&fs::read(settings)?)?
    } else {
        json!({})
    };
    let core = match config["core"].as_str() {
        Some(path) => path.strip_prefix("~/").map(|p| home_dir().join(p)).unwrap_or_else(|| PathBuf::from(path)),
        None => std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
            .flat_map(|dir| [dir.join("herdr-core"), dir.join("hc")])
            .find(|path| path.is_file())
            .context("--fixtures needs herdr-core or hc on PATH")?,
    };
    let link = bin.join("hc");
    symlink(core, &link)?;
    config["core"] = json!(link);
    fs::write(settings, serde_json::to_vec_pretty(&config)?)?;
    Ok(())
}
