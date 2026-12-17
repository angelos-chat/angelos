//! What the workspace rail's Files and Changes may show: the folders of the stored project a chat
//! belongs to, never the chat's working directory or the gateway's home folder. Outside a project
//! only Processes shows. Paths are the gateway host's, compared by the core's rules
//! (`workspace_contains`), never this Mac's. GPUI-free, so `portable/` tests it on any Unix.

use hermes_core::{
    models::{ProjectInfo, ProjectTree},
    workspace::workspace_contains,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Files,
    Changes,
    Processes,
    /// The in-app browser: offered for every chat, project or not.
    Preview,
}

impl Tab {
    /// The tabs the rail offers: Files and Changes only for a chat in a project.
    pub fn offered(in_project: bool) -> &'static [Tab] {
        if in_project {
            &[Tab::Files, Tab::Changes, Tab::Processes, Tab::Preview]
        } else {
            &[Tab::Processes, Tab::Preview]
        }
    }

    /// The tab shown for the owner's `preferred` one: Processes while Files and Changes are
    /// hidden, so the preference comes back with the next project chat.
    pub fn shown(preferred: Tab, in_project: bool) -> Tab {
        match preferred {
            Tab::Files | Tab::Changes if !in_project => Tab::Processes,
            tab => tab,
        }
    }

    /// The preference after a click on `clicked`. Outside a project a click on Processes keeps a
    /// Files or Changes preference (it is what shows meanwhile); Preview is always taken.
    pub fn chosen(preferred: Tab, clicked: Tab, in_project: bool) -> Tab {
        match (in_project, clicked, preferred) {
            (false, Tab::Processes, Tab::Files | Tab::Changes) => preferred,
            _ => clicked,
        }
    }
}

/// The stored project a chat belongs to, and the folders Files and Changes may root at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectScope {
    pub id: String,
    pub name: String,
    /// The primary folder first, then the others: no blanks, no repeats, never empty.
    pub folders: Vec<String>,
}

/// The project of the chat named by `session_ids` (its runtime id and its stored one: the tree
/// may list either). Only a stored project the owner made counts, and only while it is listed,
/// not archived, and has a folder; an auto (git root) project and "No project" are none.
pub fn project_scope(
    session_ids: &[&str],
    tree: &ProjectTree,
    stored: &[ProjectInfo],
) -> Option<ProjectScope> {
    let holds = |id: &String| !id.is_empty() && session_ids.contains(&id.as_str());
    let node = tree
        .projects
        .iter()
        .find(|node| !node.is_auto && !node.is_no_project && node.session_ids.iter().any(holds))?;
    let info = stored
        .iter()
        .find(|info| info.id == node.id && !info.archived)?;
    let mut folders: Vec<String> = Vec::new();
    for folder in info.primary_path.iter().chain(&info.folders) {
        let folder = folder.trim();
        if !folder.is_empty() && !folders.iter().any(|kept| same_folder(kept, folder)) {
            folders.push(folder.to_owned());
        }
    }
    (!folders.is_empty()).then(|| ProjectScope {
        id: info.id.clone(),
        name: info.name.clone(),
        folders,
    })
}

/// The folder the rail shows once the chat or its project changed. `previous` is the project id
/// and folder the same chat showed (`None` for another chat). The same project keeps its folder
/// while it still lists it, else goes to the primary; another project starts at the folder that
/// holds the chat's `cwd`, else the primary; no project shows no folder.
pub fn next_folder(
    previous: Option<(&str, &str)>,
    project: Option<&ProjectScope>,
    cwd: Option<&str>,
) -> Option<String> {
    let project = project?;
    if let Some((id, folder)) = previous
        && id == project.id
    {
        let kept = project
            .folders
            .iter()
            .find(|kept| same_folder(kept, folder));
        return Some(kept.unwrap_or(&project.folders[0]).clone());
    }
    // The innermost folder holding the cwd; the primary (listed first) when none does.
    let holding = cwd.into_iter().flat_map(|cwd| {
        project
            .folders
            .iter()
            .filter(move |folder| workspace_contains(folder.to_string(), cwd.to_owned()))
    });
    let innermost = holding.fold(None::<&String>, |best, folder| match best {
        Some(best) if best.len() >= folder.len() => Some(best),
        _ => Some(folder),
    });
    Some(innermost.unwrap_or(&project.folders[0]).clone())
}

/// One folder on the gateway host, however it is spelled (`/a/` and `/a` are the same).
fn same_folder(a: &str, b: &str) -> bool {
    a == b || (workspace_contains(a.into(), b.into()) && workspace_contains(b.into(), a.into()))
}

/// The folder picker's names: each folder's last segment, or its whole path where two share one.
pub fn folder_labels(folders: &[String]) -> Vec<String> {
    let last = |folder: &String| {
        let trimmed = folder.trim_end_matches('/');
        match trimmed.rsplit_once('/') {
            Some((_, name)) if !name.is_empty() => name.to_owned(),
            _ => folder.clone(),
        }
    };
    let names: Vec<String> = folders.iter().map(last).collect();
    folders
        .iter()
        .zip(&names)
        .map(|(folder, name)| {
            if names.iter().filter(|other| *other == name).count() > 1 {
                folder.clone()
            } else {
                name.clone()
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use hermes_core::models::ProjectNode;

    fn node(id: &str, sessions: &[&str], is_auto: bool, is_no_project: bool) -> ProjectNode {
        ProjectNode {
            id: id.into(),
            label: format!("{id} label"),
            path: Some(format!("/srv/{id}")),
            color: None,
            icon: None,
            is_auto,
            is_no_project,
            session_count: sessions.len() as u32,
            last_active: None,
            session_ids: sessions.iter().map(|s| s.to_string()).collect(),
        }
    }

    fn info(id: &str, primary: Option<&str>, folders: &[&str]) -> ProjectInfo {
        ProjectInfo {
            id: id.into(),
            name: format!("{id} name"),
            primary_path: primary.map(Into::into),
            archived: false,
            folders: folders.iter().map(|f| f.to_string()).collect(),
        }
    }

    fn tree(projects: Vec<ProjectNode>) -> ProjectTree {
        ProjectTree {
            projects,
            active_id: None,
        }
    }

    fn scope(id: &str, folders: &[&str]) -> ProjectScope {
        ProjectScope {
            id: id.into(),
            name: format!("{id} name"),
            folders: folders.iter().map(|f| f.to_string()).collect(),
        }
    }

    #[test]
    fn a_chat_outside_a_stored_project_has_no_folders() {
        let projects = tree(vec![
            node("none", &["plain"], false, true),
            node("repo", &["auto"], true, false),
            node("app", &["inside"], false, false),
        ]);
        let stored = [
            info("none", Some("/home/me"), &["/home/me"]),
            info("repo", Some("/home/me/repo"), &["/home/me/repo"]),
            info("app", Some("/srv/app"), &["/srv/app"]),
        ];
        assert_eq!(project_scope(&["plain"], &projects, &stored), None);
        assert_eq!(project_scope(&["auto"], &projects, &stored), None);
        assert_eq!(project_scope(&["elsewhere"], &projects, &stored), None);
        assert_eq!(project_scope(&[""], &projects, &stored), None);
        assert_eq!(
            project_scope(&["inside"], &projects, &stored),
            Some(scope("app", &["/srv/app"]))
        );
    }

    #[test]
    fn the_runtime_or_the_stored_session_id_finds_the_project() {
        let projects = tree(vec![node("app", &["stored-1"], false, false)]);
        let stored = [info("app", Some("/srv/app"), &["/srv/app"])];
        assert!(project_scope(&["runtime-1", "stored-1"], &projects, &stored).is_some());
        assert!(project_scope(&["runtime-1"], &projects, &stored).is_none());
    }

    #[test]
    fn the_primary_folder_leads_without_blanks_or_repeats() {
        let projects = tree(vec![node("app", &["s"], false, false)]);
        let stored = [info(
            "app",
            Some("/srv/b"),
            &["/srv/a", "  ", "/srv/b/", "/srv/c", "/srv/a", ""],
        )];
        assert_eq!(
            project_scope(&["s"], &projects, &stored).map(|scope| scope.folders),
            Some(vec!["/srv/b".into(), "/srv/a".into(), "/srv/c".into()])
        );
        // No primary: the folders in their order.
        let stored = [info("app", None, &["/srv/x", "/srv/y"])];
        assert_eq!(
            project_scope(&["s"], &projects, &stored).map(|scope| scope.folders),
            Some(vec!["/srv/x".into(), "/srv/y".into()])
        );
    }

    #[test]
    fn an_archived_unlisted_or_folderless_project_counts_as_none() {
        let projects = tree(vec![node("app", &["s"], false, false)]);
        let mut archived = info("app", Some("/srv/app"), &["/srv/app"]);
        archived.archived = true;
        assert_eq!(project_scope(&["s"], &projects, &[archived]), None);
        assert_eq!(project_scope(&["s"], &projects, &[]), None);
        assert_eq!(
            project_scope(&["s"], &projects, &[info("app", None, &[])]),
            None
        );
        assert_eq!(
            project_scope(&["s"], &projects, &[info("app", Some(" "), &["", " "])]),
            None
        );
    }

    #[test]
    fn a_new_chat_starts_at_the_folder_holding_its_cwd_else_the_primary() {
        let app = scope("app", &["/srv/a", "/srv/b", "/srv/b/deep"]);
        let first = |cwd| next_folder(None, Some(&app), cwd);
        assert_eq!(first(Some("/srv/b/sub")).as_deref(), Some("/srv/b"));
        assert_eq!(first(Some("/srv/b")).as_deref(), Some("/srv/b"));
        // The innermost folder that holds it.
        assert_eq!(first(Some("/srv/b/deep/x")).as_deref(), Some("/srv/b/deep"));
        // Segment boundaries: `/srv/bb` is not inside `/srv/b`.
        assert_eq!(first(Some("/srv/bb")).as_deref(), Some("/srv/a"));
        assert_eq!(first(Some("/tmp/other")).as_deref(), Some("/srv/a"));
        assert_eq!(first(Some("relative/path")).as_deref(), Some("/srv/a"));
        assert_eq!(first(None).as_deref(), Some("/srv/a"));
        assert_eq!(next_folder(None, None, Some("/srv/a")), None);
    }

    #[test]
    fn the_same_project_keeps_its_folder_until_the_folder_goes() {
        let renamed = ProjectScope {
            name: "Renamed".into(),
            ..scope("app", &["/srv/a", "/srv/b"])
        };
        let kept = next_folder(Some(("app", "/srv/b")), Some(&renamed), Some("/srv/a"));
        assert_eq!(kept.as_deref(), Some("/srv/b"));
        // Its folder was taken out: the primary.
        let removed = scope("app", &["/srv/c", "/srv/a"]);
        let fallback = next_folder(Some(("app", "/srv/b")), Some(&removed), Some("/srv/a"));
        assert_eq!(fallback.as_deref(), Some("/srv/c"));
        // Moved to another project: that one's folder holding the cwd.
        let other = scope("web", &["/srv/w", "/srv/x"]);
        let moved = next_folder(Some(("app", "/srv/b")), Some(&other), Some("/srv/x/src"));
        assert_eq!(moved.as_deref(), Some("/srv/x"));
        // Out of every project.
        assert_eq!(
            next_folder(Some(("app", "/srv/b")), None, Some("/srv/b")),
            None
        );
    }

    #[test]
    fn files_and_changes_hide_outside_a_project_and_the_preference_returns() {
        assert_eq!(
            Tab::offered(true),
            &[Tab::Files, Tab::Changes, Tab::Processes, Tab::Preview]
        );
        assert_eq!(Tab::offered(false), &[Tab::Processes, Tab::Preview]);
        assert_eq!(Tab::shown(Tab::Files, false), Tab::Processes);
        assert_eq!(Tab::shown(Tab::Changes, false), Tab::Processes);
        assert_eq!(Tab::shown(Tab::Files, true), Tab::Files);
        // A click on Processes outside a project keeps Changes for the next project chat.
        let kept = Tab::chosen(Tab::Changes, Tab::Processes, false);
        assert_eq!(Tab::shown(kept, true), Tab::Changes);
        assert_eq!(
            Tab::chosen(Tab::Changes, Tab::Processes, true),
            Tab::Processes
        );
    }

    #[test]
    fn preview_is_offered_and_kept_with_or_without_a_project() {
        assert_eq!(Tab::shown(Tab::Preview, false), Tab::Preview);
        assert_eq!(Tab::shown(Tab::Preview, true), Tab::Preview);
        assert_eq!(Tab::chosen(Tab::Files, Tab::Preview, false), Tab::Preview);
        assert_eq!(Tab::chosen(Tab::Preview, Tab::Processes, false), Tab::Processes);
        assert_eq!(Tab::shown(Tab::Processes, false), Tab::Processes);
    }

    #[test]
    fn folder_names_are_last_segments_unless_two_share_one() {
        let folders: Vec<String> = ["/srv/a/app", "/srv/b/app", "/srv/web/", "/"]
            .iter()
            .map(|f| f.to_string())
            .collect();
        assert_eq!(
            folder_labels(&folders),
            vec!["/srv/a/app", "/srv/b/app", "web", "/"]
        );
    }
}
