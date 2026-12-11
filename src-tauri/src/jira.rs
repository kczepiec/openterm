//! Jira Cloud for the board: each workspace can link one Jira project. The site and email come from the
//! page; the API token lives in the secret store under `jira:<workspace>` and never goes back to the page.
//! Calls use basic auth (email + API token) against the REST API v3.

use serde::Serialize;
use serde_json::{json, Value};
use std::time::Duration;

fn token_key(ws: &str) -> String {
    format!("jira:{ws}")
}

/// `https://name.atlassian.net`, no path, no trailing slash.
fn site_url(site: &str) -> Result<String, String> {
    let s = site.trim().trim_end_matches('/');
    let s = if s.contains("://") { s.to_string() } else { format!("https://{s}") };
    let ok = s.starts_with("https://") && s[8..].chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-') && s[8..].contains('.');
    if ok { Ok(s) } else { Err(crate::t!("Enter the Jira site as https://your-company.atlassian.net", "Podaj witrynę Jiry jako https://twoja-firma.atlassian.net")) }
}

fn project_key(p: &str) -> Result<String, String> {
    let p = p.trim().to_uppercase();
    let ok = p.len() >= 2 && p.len() <= 20 && p.starts_with(|c: char| c.is_ascii_uppercase()) && p.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
    if ok { Ok(p) } else { Err(crate::t!("A project key looks like OPS or WEB2", "Klucz projektu wygląda jak OPS albo WEB2")) }
}

fn issue_key(k: &str) -> Result<&str, String> {
    let ok = k.split_once('-').is_some_and(|(p, n)| project_key(p).is_ok() && !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()));
    if ok { Ok(k) } else { Err(format!("Bad issue key: {k}")) }
}

struct Conn {
    site: String,
    email: String,
    token: String,
}

fn conn(ws: &str, site: &str, email: &str) -> Result<Conn, String> {
    let token = crate::secrets::get(&token_key(ws))
        .ok_or_else(|| crate::t!("No Jira API token for this workspace.", "Brak tokenu API Jiry dla tego workspace'u."))?;
    Ok(Conn { site: site_url(site)?, email: email.trim().to_string(), token })
}

async fn call(c: &Conn, method: reqwest::Method, path: &str, body: Option<Value>) -> Result<Value, String> {
    let client = reqwest::Client::builder().timeout(Duration::from_secs(20)).build().map_err(|e| e.to_string())?;
    let mut req = client
        .request(method, format!("{}{path}", c.site))
        .basic_auth(&c.email, Some(&c.token))
        .header("Accept", "application/json");
    if let Some(b) = body {
        req = req.json(&b);
    }
    let resp = req.send().await.map_err(|e| crate::t!("Can't reach Jira: {}", "Nie można połączyć się z Jirą: {}", e))?;
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if status.as_u16() == 401 || status.as_u16() == 403 {
        return Err(crate::t!("Jira refused the email or API token.", "Jira odrzuciła e-mail albo token API."));
    }
    if !status.is_success() {
        // Jira explains in errorMessages / errors
        let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        let mut msgs: Vec<String> = v["errorMessages"].as_array().map(|a| a.iter().filter_map(|m| m.as_str().map(String::from)).collect()).unwrap_or_default();
        if let Some(o) = v["errors"].as_object() {
            msgs.extend(o.values().filter_map(|m| m.as_str().map(String::from)));
        }
        return Err(if msgs.is_empty() { format!("Jira: HTTP {status}") } else { format!("Jira: {}", msgs.join("; ")) });
    }
    if text.is_empty() { Ok(Value::Null) } else { serde_json::from_str(&text).map_err(|e| e.to_string()) }
}

/// Plain text out of Atlassian Document Format: text nodes, a line break after each block.
fn adf_text(v: &Value) -> String {
    fn walk(v: &Value, out: &mut String) {
        match v["type"].as_str() {
            Some("text") => out.push_str(v["text"].as_str().unwrap_or("")),
            Some("hardBreak") => out.push('\n'),
            _ => {}
        }
        if let Some(kids) = v["content"].as_array() {
            for k in kids {
                walk(k, out);
            }
            if matches!(v["type"].as_str(), Some("paragraph" | "heading" | "listItem" | "codeBlock" | "blockquote")) && !out.ends_with('\n') {
                out.push('\n');
            }
        }
    }
    let mut s = String::new();
    walk(v, &mut s);
    s.trim().to_string()
}

fn adf_doc(text: &str) -> Value {
    let paras: Vec<Value> = text
        .split("\n\n")
        .filter(|p| !p.trim().is_empty())
        .map(|p| json!({ "type": "paragraph", "content": [{ "type": "text", "text": p.trim() }] }))
        .collect();
    json!({ "type": "doc", "version": 1, "content": paras })
}

/// Saves or (with an empty value) removes the workspace's API token.
#[tauri::command]
pub fn jira_token_set(ws: String, token: String) -> Result<(), String> {
    if token.trim().is_empty() { crate::secrets::delete(&token_key(&ws)) } else { crate::secrets::set(&token_key(&ws), token.trim()) }
}

#[tauri::command]
pub fn jira_token_has(ws: String) -> bool {
    crate::secrets::get(&token_key(&ws)).is_some()
}

/// Checks the connection and the project; returns "<user> · <project name>".
#[tauri::command]
pub async fn jira_test(ws: String, site: String, email: String, project: String) -> Result<String, String> {
    let c = conn(&ws, &site, &email)?;
    let me = call(&c, reqwest::Method::GET, "/rest/api/3/myself", None).await?;
    let p = call(&c, reqwest::Method::GET, &format!("/rest/api/3/project/{}", project_key(&project)?), None).await?;
    Ok(format!("{} · {}", me["displayName"].as_str().unwrap_or("?"), p["name"].as_str().unwrap_or("?")))
}

#[derive(Serialize)]
pub struct Issue {
    key: String,
    summary: String,
    description: String,
    status: String,
    /// new, indeterminate or done
    category: String,
    updated: String,
}

/// The project's open issues and the ones finished in the last 14 days, newest first.
#[tauri::command]
pub async fn jira_issues(ws: String, site: String, email: String, project: String) -> Result<Vec<Issue>, String> {
    let c = conn(&ws, &site, &email)?;
    let jql = format!("project = \"{}\" AND (statusCategory != Done OR updated >= -14d) ORDER BY updated DESC", project_key(&project)?);
    let mut out = vec![];
    let mut next: Option<String> = None;
    // at most 300 issues: the board keeps 300 cards
    while out.len() < 300 {
        let mut body = json!({ "jql": jql, "fields": ["summary", "description", "status", "updated"], "maxResults": 100 });
        if let Some(n) = &next {
            body["nextPageToken"] = json!(n);
        }
        let v = call(&c, reqwest::Method::POST, "/rest/api/3/search/jql", Some(body)).await?;
        for i in v["issues"].as_array().into_iter().flatten() {
            let f = &i["fields"];
            out.push(Issue {
                key: i["key"].as_str().unwrap_or_default().to_string(),
                summary: f["summary"].as_str().unwrap_or_default().to_string(),
                description: adf_text(&f["description"]),
                status: f["status"]["name"].as_str().unwrap_or_default().to_string(),
                category: f["status"]["statusCategory"]["key"].as_str().unwrap_or("new").to_string(),
                updated: f["updated"].as_str().unwrap_or_default().to_string(),
            });
        }
        next = v["nextPageToken"].as_str().map(String::from);
        if next.is_none() {
            break;
        }
    }
    Ok(out)
}

/// Moves the issue to a status in the board column's category: todo → To Do, doing → In Progress,
/// review → an in-progress status named like review, done → Done. Returns the new status name, or the
/// current one when the issue is already there or no transition fits.
#[tauri::command]
pub async fn jira_move(ws: String, site: String, email: String, key: String, column: String) -> Result<String, String> {
    let c = conn(&ws, &site, &email)?;
    let key = issue_key(&key)?;
    let issue = call(&c, reqwest::Method::GET, &format!("/rest/api/3/issue/{key}?fields=status"), None).await?;
    let now = issue["fields"]["status"]["name"].as_str().unwrap_or_default().to_string();
    let now_cat = issue["fields"]["status"]["statusCategory"]["key"].as_str().unwrap_or_default();
    let reviewish = |n: &str| { let n = n.to_lowercase(); ["review", "test", "qa", "verif", "przegl"].iter().any(|w| n.contains(w)) };
    let want = match column.as_str() { "todo" => "new", "doing" | "review" => "indeterminate", "done" => "done", _ => return Err(format!("Bad column: {column}")) };
    let review = column == "review";
    if now_cat == want && (column != "doing" || !reviewish(&now)) && (!review || reviewish(&now)) {
        return Ok(now);
    }
    let t = call(&c, reqwest::Method::GET, &format!("/rest/api/3/issue/{key}/transitions"), None).await?;
    let list: Vec<&Value> = t["transitions"].as_array().into_iter().flatten().filter(|x| x["to"]["statusCategory"]["key"].as_str() == Some(want)).collect();
    let target = name_of_to(&list, |n| review == reviewish(n)).or_else(|| list.first().copied());
    let Some(target) = target else { return Ok(now) };
    let id = target["id"].as_str().unwrap_or_default();
    call(&c, reqwest::Method::POST, &format!("/rest/api/3/issue/{key}/transitions"), Some(json!({ "transition": { "id": id } }))).await?;
    Ok(target["to"]["name"].as_str().unwrap_or_default().to_string())
}

fn name_of_to<'a>(list: &[&'a Value], f: impl Fn(&str) -> bool) -> Option<&'a Value> {
    list.iter().copied().find(|x| f(x["to"]["name"].as_str().unwrap_or_default()))
}

/// Creates an issue in the project (type Task, else the first non-subtask type). Returns its key.
#[tauri::command]
pub async fn jira_create(ws: String, site: String, email: String, project: String, summary: String, description: String) -> Result<String, String> {
    let c = conn(&ws, &site, &email)?;
    let project = project_key(&project)?;
    let types = call(&c, reqwest::Method::GET, &format!("/rest/api/3/issue/createmeta/{project}/issuetypes"), None).await?;
    let list: Vec<&Value> = types["issueTypes"].as_array().into_iter().flatten().filter(|t| !t["subtask"].as_bool().unwrap_or(false)).collect();
    let ty = list.iter().find(|t| t["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case("task") || n.eq_ignore_ascii_case("zadanie")))
        .or_else(|| list.first())
        .ok_or_else(|| crate::t!("The Jira project has no issue type to create.", "Projekt w Jirze nie ma typu zgłoszenia do utworzenia."))?;
    let mut fields = json!({ "project": { "key": project }, "summary": summary.trim(), "issuetype": { "id": ty["id"] } });
    if !description.trim().is_empty() {
        fields["description"] = adf_doc(&description);
    }
    let v = call(&c, reqwest::Method::POST, "/rest/api/3/issue", Some(json!({ "fields": fields }))).await?;
    v["key"].as_str().map(String::from).ok_or_else(|| "Jira: no key in the answer".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_site_and_keys() {
        assert_eq!(site_url("acme.atlassian.net/").unwrap(), "https://acme.atlassian.net");
        assert!(site_url("http://acme.atlassian.net").is_err());
        assert!(site_url("https://acme.atlassian.net/x?y").is_err());
        assert_eq!(project_key(" ops ").unwrap(), "OPS");
        assert!(project_key("OPS\" OR 1=1").is_err());
        assert!(issue_key("OPS-12").is_ok());
        assert!(issue_key("OPS-12/../x").is_err());
    }

    #[test]
    fn reads_adf() {
        let v = json!({ "type": "doc", "content": [
            { "type": "paragraph", "content": [{ "type": "text", "text": "One" }, { "type": "hardBreak" }, { "type": "text", "text": "two" }] },
            { "type": "paragraph", "content": [{ "type": "text", "text": "Three" }] } ] });
        assert_eq!(adf_text(&v), "One\ntwo\nThree");
        assert_eq!(adf_doc("a\n\nb")["content"].as_array().unwrap().len(), 2);
    }
}
