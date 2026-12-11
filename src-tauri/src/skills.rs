// Agent skills: folders that hold a SKILL.md (front matter `name` and `description`, then the
// instructions) and any files it refers to. OpenTerm keeps a library of them in its config folder;
// an agent lists the ones attached to it and reads a SKILL.md when a task calls for it.
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Manager};

const FILE: &str = "SKILL.md";
/// A skill folder larger than this is not imported.
const MAX_BYTES: u64 = 5 * 1024 * 1024;
const MAX_NAME: usize = 64;
const MAX_DESCRIPTION: usize = 1024;

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Skill {
    pub slug: String,
    pub name: String,
    pub description: String,
    /// Absolute path of the SKILL.md.
    pub path: String,
    pub files: usize,
}

#[derive(Serialize)]
pub struct Found {
    pub path: String,
    pub name: String,
    pub description: String,
    pub source: String,
}

#[derive(Serialize)]
pub struct SkillText {
    pub name: String,
    pub description: String,
    pub body: String,
}

fn home_setting(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(app.path().app_config_dir().map_err(|e| e.to_string())?.join("agents-home.txt"))
}

/// The folder agents work in (default ~/OpenTerm): `Agents/<agent>` for each agent and `Skills`.
pub(crate) fn home(app: &AppHandle) -> Result<PathBuf, String> {
    let set = fs::read_to_string(home_setting(app)?).ok().map(|s| PathBuf::from(s.trim())).filter(|p| p.is_absolute());
    let dir = match set {
        Some(p) => p,
        None => dirs::home_dir().ok_or("no home folder")?.join("OpenTerm"),
    };
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir)
}

pub(crate) fn root(app: &AppHandle) -> Result<PathBuf, String> {
    let dir = home(app)?.join("Skills");
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir)
}

#[tauri::command]
pub fn agents_home_get(app: AppHandle) -> Result<String, String> {
    Ok(home(&app)?.to_string_lossy().to_string())
}

/// Sets the agents folder; an empty path goes back to the default. Existing files are not moved.
#[tauri::command]
pub fn agents_home_set(app: AppHandle, path: String) -> Result<String, String> {
    let file = home_setting(&app)?;
    let p = path.trim();
    if p.is_empty() {
        let _ = fs::remove_file(&file);
    } else {
        if !Path::new(p).is_absolute() {
            return Err("Choose a full folder path".into());
        }
        fs::create_dir_all(p).map_err(|e| e.to_string())?;
        if let Some(d) = file.parent() {
            fs::create_dir_all(d).map_err(|e| e.to_string())?;
        }
        fs::write(&file, p).map_err(|e| e.to_string())?;
    }
    Ok(home(&app)?.to_string_lossy().to_string())
}

/// Pasted or dropped data larger than this is refused.
const MAX_ATTACHMENT: usize = 25 * 1024 * 1024;

/// Saves a pasted file or image under `<agents folder>/Attachments` and returns its path.
#[tauri::command]
pub fn agent_attach_save(app: AppHandle, name: String, data: Vec<u8>) -> Result<String, String> {
    if data.len() > MAX_ATTACHMENT {
        return Err("The file is larger than 25 MB".into());
    }
    // keep the extension, drop anything that could leave the folder
    let base = Path::new(&name).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let safe: String = base.chars().map(|c| if c.is_alphanumeric() || matches!(c, '.' | '-' | '_') { c } else { '-' }).collect();
    let safe = safe.trim_start_matches('.').chars().rev().take(80).collect::<String>().chars().rev().collect::<String>();
    let safe = if safe.is_empty() { "pasted".to_string() } else { safe };
    let dir = home(&app)?.join("Attachments");
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let id = uuid::Uuid::new_v4().simple().to_string();
    let path = dir.join(format!("{}-{safe}", &id[..8]));
    fs::write(&path, data).map_err(|e| e.to_string())?;
    Ok(path.to_string_lossy().to_string())
}

/// An agent's own folder, used as its working folder when it has no project.
#[tauri::command]
pub fn agent_workspace(app: AppHandle, id: String, name: String) -> Result<String, String> {
    let short: String = id.chars().filter(|c| c.is_ascii_alphanumeric()).take(6).collect();
    let dir = home(&app)?.join("Agents").join(format!("{}-{short}", slugify(&name)));
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir.to_string_lossy().to_string())
}

/// Splits a SKILL.md into its front matter fields and body.
fn parse(text: &str) -> SkillText {
    let mut name = String::new();
    let mut description = String::new();
    let mut body = text;
    let t = text.trim_start_matches('\u{feff}');
    if let Some(rest) = t.strip_prefix("---") {
        if let Some(end) = rest.find("\n---") {
            for line in rest[..end].lines() {
                if let Some((k, v)) = line.split_once(':') {
                    let v = v.trim().trim_matches('"').trim_matches('\'').to_string();
                    match k.trim() {
                        "name" => name = v,
                        "description" => description = v,
                        _ => {}
                    }
                }
            }
            body = rest[end + 4..].trim_start_matches(['\r', '\n']);
        }
    }
    SkillText { name, description, body: body.to_string() }
}

fn one_line(s: &str, max: usize) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(max).collect()
}

fn slugify(s: &str) -> String {
    let mut out = String::new();
    for c in s.to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    let out = out.trim_matches('-').chars().take(MAX_NAME).collect::<String>();
    if out.is_empty() { "skill".into() } else { out }
}

fn valid_slug(s: &str) -> bool {
    !s.is_empty() && s.len() <= MAX_NAME && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') && !s.starts_with('-')
}

fn unique_slug(root: &Path, base: &str) -> String {
    let base = slugify(base);
    if !root.join(&base).exists() {
        return base;
    }
    (2..).map(|n| format!("{base}-{n}")).find(|s| !root.join(s).exists()).unwrap()
}

fn count_files(dir: &Path) -> usize {
    fs::read_dir(dir).map(|r| r.flatten().map(|e| {
        let p = e.path();
        if p.is_dir() { count_files(&p) } else { 1 }
    }).sum()).unwrap_or(0)
}

fn read_skill(dir: &Path) -> Option<SkillText> {
    fs::read_to_string(dir.join(FILE)).ok().map(|t| parse(&t))
}

pub(crate) fn list_in(root: &Path) -> Vec<Skill> {
    let mut out: Vec<Skill> = fs::read_dir(root).map(|r| r.flatten().filter_map(|e| {
        let dir = e.path();
        let slug = e.file_name().to_string_lossy().to_string();
        if !dir.is_dir() || !valid_slug(&slug) { return None; }
        let s = read_skill(&dir)?;
        Some(Skill {
            name: if s.name.is_empty() { slug.clone() } else { s.name },
            description: s.description,
            path: dir.join(FILE).to_string_lossy().to_string(),
            files: count_files(&dir),
            slug,
        })
    }).collect()).unwrap_or_default();
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    out
}

fn dir_size(dir: &Path) -> u64 {
    fs::read_dir(dir).map(|r| r.flatten().map(|e| {
        let p = e.path();
        match fs::symlink_metadata(&p) {
            Ok(m) if m.is_dir() => dir_size(&p),
            Ok(m) => m.len(),
            Err(_) => 0,
        }
    }).sum()).unwrap_or(0)
}

/// Copies a folder; symlinks are left out, so nothing outside it comes along.
fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    fs::create_dir_all(to)?;
    for e in fs::read_dir(from)?.flatten() {
        let m = fs::symlink_metadata(e.path())?;
        let dest = to.join(e.file_name());
        if m.is_dir() {
            copy_dir(&e.path(), &dest)?;
        } else if m.is_file() {
            fs::copy(e.path(), dest)?;
        }
    }
    Ok(())
}

pub(crate) fn import_into(root: &Path, src: &Path) -> Result<Skill, String> {
    let src = src.canonicalize().map_err(|e| e.to_string())?;
    if src.starts_with(root.canonicalize().map_err(|e| e.to_string())?) {
        return Err("This skill is already in the library".into());
    }
    let s = read_skill(&src).ok_or("The folder has no SKILL.md")?;
    if dir_size(&src) > MAX_BYTES {
        return Err("The skill folder is larger than 5 MB".into());
    }
    let base = if s.name.is_empty() { src.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default() } else { s.name.clone() };
    let slug = unique_slug(root, &base);
    copy_dir(&src, &root.join(&slug)).map_err(|e| e.to_string())?;
    list_in(root).into_iter().find(|x| x.slug == slug).ok_or_else(|| "import failed".into())
}

pub(crate) fn save_in(root: &Path, slug: Option<String>, name: &str, description: &str, body: &str) -> Result<Skill, String> {
    let name = one_line(name, MAX_NAME);
    let description = one_line(description, MAX_DESCRIPTION);
    if name.is_empty() {
        return Err("A skill needs a name".into());
    }
    let slug = match slug {
        Some(s) if valid_slug(&s) && root.join(&s).is_dir() => s,
        Some(_) => return Err("unknown skill".into()),
        None => unique_slug(root, &name),
    };
    let dir = root.join(&slug);
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let text = format!("---\nname: {name}\ndescription: {description}\n---\n\n{}\n", body.trim_end());
    fs::write(dir.join(FILE), text).map_err(|e| e.to_string())?;
    list_in(root).into_iter().find(|x| x.slug == slug).ok_or_else(|| "save failed".into())
}

#[tauri::command]
pub fn skills_list(app: AppHandle) -> Result<Vec<Skill>, String> {
    Ok(list_in(&root(&app)?))
}

#[tauri::command]
pub fn skill_read(app: AppHandle, slug: String) -> Result<SkillText, String> {
    if !valid_slug(&slug) {
        return Err("unknown skill".into());
    }
    read_skill(&root(&app)?.join(&slug)).ok_or_else(|| "unknown skill".into())
}

#[tauri::command]
pub fn skill_save(app: AppHandle, slug: Option<String>, name: String, description: String, body: String) -> Result<Skill, String> {
    save_in(&root(&app)?, slug, &name, &description, &body)
}

#[tauri::command]
pub fn skill_delete(app: AppHandle, slug: String) -> Result<(), String> {
    if !valid_slug(&slug) {
        return Err("unknown skill".into());
    }
    let dir = root(&app)?.join(&slug);
    if dir.is_dir() {
        fs::remove_dir_all(dir).map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[tauri::command]
pub fn skill_import(app: AppHandle, path: String) -> Result<Skill, String> {
    import_into(&root(&app)?, Path::new(&path))
}

/// Skills already on this Mac, in the folders Claude Code, Codex and other agents read.
#[tauri::command]
pub fn skills_discover() -> Vec<Found> {
    let Some(home) = dirs::home_dir() else { return vec![] };
    let mut out = vec![];
    for (rel, source) in [(".claude/skills", "Claude Code"), (".agents/skills", "Agents"), (".codex/skills", "Codex")] {
        let base = home.join(rel);
        for e in fs::read_dir(&base).into_iter().flatten().flatten() {
            let dir = e.path();
            if let Some(s) = dir.is_dir().then(|| read_skill(&dir)).flatten() {
                out.push(Found {
                    name: if s.name.is_empty() { e.file_name().to_string_lossy().to_string() } else { s.name },
                    description: s.description,
                    path: dir.to_string_lossy().to_string(),
                    source: source.into(),
                });
            }
        }
    }
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("openterm-skills-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn reads_front_matter_and_body() {
        let s = parse("---\nname: Release\ndescription: \"How we ship\"\n---\n\n# Steps\n1. tag\n");
        assert_eq!(s.name, "Release");
        assert_eq!(s.description, "How we ship");
        assert!(s.body.starts_with("# Steps"));
        let plain = parse("just text");
        assert_eq!(plain.name, "");
        assert_eq!(plain.body, "just text");
    }

    #[test]
    fn saves_imports_and_keeps_slugs_unique() {
        let lib = tmp("lib");
        let a = save_in(&lib, None, "Code review!", "Review\na diff", "Be brief.").unwrap();
        assert_eq!(a.slug, "code-review");
        assert_eq!(a.description, "Review a diff");
        let b = save_in(&lib, None, "Code review", "", "x").unwrap();
        assert_eq!(b.slug, "code-review-2");
        assert!(save_in(&lib, Some("../evil".into()), "x", "", "").is_err());

        let src = tmp("src");
        fs::write(src.join(FILE), "---\nname: Deploy\ndescription: d\n---\nbody").unwrap();
        fs::create_dir_all(src.join("scripts")).unwrap();
        fs::write(src.join("scripts/run.sh"), "echo").unwrap();
        let c = import_into(&lib, &src).unwrap();
        assert_eq!((c.slug.as_str(), c.files), ("deploy", 2));
        assert!(import_into(&lib, &lib.join("deploy")).is_err());
        assert!(import_into(&lib, &tmp("empty")).is_err());
        assert_eq!(list_in(&lib).len(), 3);
    }
}
