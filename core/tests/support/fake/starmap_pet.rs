//! Fake handlers for Batch 9 Slice 6: Starmap (`/api/learning/*`) and Pet (`pet.*`).
//! Built directly from `hermes_cli/web_routers/status.py:764-815` and
//! `tui_gateway/methods_session.py:1491-1764`.

use std::collections::HashMap;

use serde_json::{json, Value};

use super::{workspace::json_reply, FakeState, Reply};

/// 1x1 transparent PNG (68 bytes).
const DEMO_PNG_B64: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";

#[derive(Clone)]
pub struct FakeStarmapNode {
    pub id: String,
    pub label: String,
    pub kind: String,
    pub memory_source: Option<String>,
    pub category: String,
    pub use_count: u64,
    pub state: String,
    pub pinned: bool,
    pub content: String,
}

#[derive(Clone)]
pub struct FakePetRow {
    pub slug: String,
    pub display_name: String,
    pub installed: bool,
    pub spritesheet_url: String,
    pub curated: Option<bool>,
    pub generated: bool,
    pub revision: String,
}

pub struct FakeStarmapPet {
    pub nodes: Vec<FakeStarmapNode>,
    pub edges: Vec<(String, String)>,
    pub last_starmap_profile: Option<String>,
    pub pets: Vec<FakePetRow>,
    pub pet_enabled: bool,
    pub active_pet: String,
    pub pet_scale: f64,
    pub pet_cancelled_tokens: Vec<String>,
    pub emit_pet_progress: bool,
}

impl Default for FakeStarmapPet {
    fn default() -> Self {
        Self {
            nodes: vec![
                FakeStarmapNode {
                    id: "skill:swift-testing".into(),
                    label: "swift-testing".into(),
                    kind: "skill".into(),
                    memory_source: None,
                    category: "engineering".into(),
                    use_count: 7,
                    state: "active".into(),
                    pinned: false,
                    content: "# swift-testing\nUse async XCTest on Linux.\n".into(),
                },
                FakeStarmapNode {
                    id: "skill:security-rules".into(),
                    label: "security-rules".into(),
                    kind: "skill".into(),
                    memory_source: None,
                    category: "security".into(),
                    use_count: 3,
                    state: "active".into(),
                    pinned: true,
                    content: "# security-rules\nPinned guardrail skill.\n".into(),
                },
                FakeStarmapNode {
                    id: "mem:macos-hints".into(),
                    label: "macOS SwiftUI Hints".into(),
                    kind: "memory".into(),
                    memory_source: Some("MEMORY.md".into()),
                    category: "memory".into(),
                    use_count: 2,
                    state: "active".into(),
                    pinned: false,
                    content: "Prefer optional selection bindings in SwiftUI List.".into(),
                },
            ],
            edges: vec![("mem:macos-hints".into(), "skill:swift-testing".into())],
            last_starmap_profile: None,
            pets: vec![
                FakePetRow {
                    slug: "hermes-owl".into(),
                    display_name: "Hermes Owl".into(),
                    installed: true,
                    spritesheet_url: "https://cdn.example.invalid/pets/hermes-owl.png".into(),
                    curated: Some(true),
                    generated: false,
                    revision: "rev-owl-1".into(),
                },
                FakePetRow {
                    slug: "hermes-fox".into(),
                    display_name: "Hermes Fox".into(),
                    installed: false,
                    spritesheet_url: "https://cdn.example.invalid/pets/hermes-fox.png".into(),
                    curated: Some(true),
                    generated: false,
                    revision: "rev-fox-1".into(),
                },
                FakePetRow {
                    slug: "custom-sprite".into(),
                    display_name: "Custom Sprite".into(),
                    installed: true,
                    spritesheet_url: String::new(),
                    curated: Some(false),
                    generated: true,
                    revision: "rev-custom-1".into(),
                },
            ],
            pet_enabled: true,
            active_pet: "hermes-owl".into(),
            pet_scale: 0.33,
            pet_cancelled_tokens: Vec::new(),
            emit_pet_progress: true,
        }
    }
}

fn pet_state_rows() -> Value {
    json!([
        "idle",
        "running-right",
        "running-left",
        "waving",
        "jumping",
        "failed",
        "waiting",
        "running",
        "review"
    ])
}

impl FakeStarmapPet {
    fn active_row(&self) -> Option<&FakePetRow> {
        self.pets.iter().find(|p| p.slug == self.active_pet)
    }

    fn meta_json(&self) -> Value {
        if !self.pet_enabled {
            return json!({ "enabled": false });
        }
        let Some(row) = self.active_row() else {
            return json!({ "enabled": false });
        };
        json!({
            "enabled": true,
            "slug": row.slug,
            "displayName": row.display_name,
            "scale": self.pet_scale,
            "spritesheetRevision": row.revision,
        })
    }

    fn sprite_payload_json(row: &FakePetRow, scale: f64) -> Value {
        json!({
            "slug": row.slug,
            "displayName": row.display_name,
            "mime": "image/png",
            "spritesheetBase64": DEMO_PNG_B64,
            "spritesheetRevision": row.revision,
            "frameW": 192,
            "frameH": 208,
            "framesPerState": 6,
            "framesByState": { "idle": 6, "wave": 6, "run": 6 },
            "framesByRow": { "idle": 6, "waving": 6, "running": 6 },
            "loopMs": 1100,
            "scale": scale,
            "stateRows": pet_state_rows(),
        })
    }
}

impl FakeState {
    pub(super) fn rest_starmap(
        &mut self,
        verb: &str,
        path: &str,
        query: &HashMap<String, String>,
        body: &Value,
    ) -> Option<(&'static str, &'static str, String)> {
        if self.disabled_rest_routes.contains(path) {
            return None;
        }
        if let Some(p) = query.get("profile") {
            self.starmap.last_starmap_profile = Some(p.clone());
        } else if let Some(p) = body.get("profile").and_then(Value::as_str) {
            self.starmap.last_starmap_profile = Some(p.to_owned());
        }
        match (verb, path) {
            ("GET", "/api/learning/graph") => {
                let nodes: Vec<Value> = self
                    .starmap
                    .nodes
                    .iter()
                    .map(|n| {
                        json!({
                            "id": n.id,
                            "label": n.label,
                            "kind": n.kind,
                            "memorySource": n.memory_source,
                            "timestamp": "2026-11-14T00:00:00Z",
                            "category": n.category,
                            "useCount": n.use_count,
                            "state": n.state,
                            "createdBy": if n.kind == "skill" { json!("agent") } else { Value::Null },
                            "pinned": n.pinned,
                        })
                    })
                    .collect();
                let edges: Vec<Value> = self
                    .starmap
                    .edges
                    .iter()
                    .map(|(s, t)| json!({ "source": s, "target": t }))
                    .collect();
                let mut counts: HashMap<String, u64> = HashMap::new();
                let mut learned_skills = 0u64;
                let mut memory_nodes = 0u64;
                let mut total_uses = 0u64;
                for n in &self.starmap.nodes {
                    *counts.entry(n.category.clone()).or_insert(0) += 1;
                    if n.kind == "skill" {
                        learned_skills += 1;
                    } else {
                        memory_nodes += 1;
                    }
                    total_uses += n.use_count;
                }
                let clusters: Vec<Value> = counts
                    .iter()
                    .map(|(cat, c)| json!({ "category": cat, "count": c }))
                    .collect();
                let memory: Vec<Value> = self
                    .starmap
                    .nodes
                    .iter()
                    .filter(|n| n.kind == "memory")
                    .map(|n| {
                        json!({
                            "source": n.memory_source.clone().unwrap_or_else(|| "MEMORY.md".into()),
                            "timestamp": "2026-11-14T00:00:00Z",
                            "title": n.label,
                            "body": n.content,
                            "fingerprint": n.id,
                        })
                    })
                    .collect();
                Some(json_reply(
                    "200 OK",
                    json!({
                        "nodes": nodes,
                        "edges": edges,
                        "clusters": clusters,
                        "memory": memory,
                        "stats": {
                            "learned_skills": learned_skills,
                            "memory_nodes": memory_nodes,
                            "memory_skill_edges": self.starmap.edges.len(),
                            "total_uses": total_uses,
                            "categories": counts.len(),
                        }
                    }),
                ))
            }
            ("GET", "/api/learning/node") => {
                let id = query.get("id").map(String::as_str).unwrap_or_default();
                if let Some(node) = self.starmap.nodes.iter().find(|n| n.id == id) {
                    Some(json_reply(
                        "200 OK",
                        json!({
                            "ok": true,
                            "kind": node.kind,
                            "id": node.id,
                            "label": node.label,
                            "content": node.content,
                        }),
                    ))
                } else {
                    Some(json_reply(
                        "404 Not Found",
                        json!({ "detail": format!("Unknown node: {id}") }),
                    ))
                }
            }
            ("PUT", "/api/learning/node") => {
                let id = body["id"].as_str().unwrap_or_default();
                let content = body["content"].as_str().unwrap_or_default();
                if content.trim().is_empty() {
                    return Some(json_reply(
                        "400 Bad Request",
                        json!({ "detail": "Content cannot be empty." }),
                    ));
                }
                if let Some(node) = self.starmap.nodes.iter_mut().find(|n| n.id == id) {
                    node.content = content.to_owned();
                    Some(json_reply(
                        "200 OK",
                        json!({ "ok": true, "message": format!("Updated {}", node.label) }),
                    ))
                } else {
                    Some(json_reply(
                        "400 Bad Request",
                        json!({ "detail": format!("Unknown node: {id}") }),
                    ))
                }
            }
            ("DELETE", "/api/learning/node") => {
                let id = body["id"].as_str().unwrap_or_default();
                let Some(pos) = self.starmap.nodes.iter().position(|n| n.id == id) else {
                    return Some(json_reply(
                        "400 Bad Request",
                        json!({ "detail": format!("Unknown node: {id}") }),
                    ));
                };
                if self.starmap.nodes[pos].pinned {
                    return Some(json_reply(
                        "400 Bad Request",
                        json!({ "detail": "Cannot delete a pinned skill." }),
                    ));
                }
                let removed = self.starmap.nodes.remove(pos);
                self.starmap
                    .edges
                    .retain(|(s, t)| s != &removed.id && t != &removed.id);
                Some(json_reply(
                    "200 OK",
                    json!({ "ok": true, "message": format!("Archived {}", removed.label) }),
                ))
            }
            _ => None,
        }
    }

    pub(super) fn handle_pet_rpc(&mut self, method: &str, p: &Value) -> Option<Reply> {
        match method {
            "pet.info.meta" => Some(Ok(self.starmap.meta_json())),
            "pet.info" => {
                if !self.starmap.pet_enabled {
                    return Some(Ok(json!({ "enabled": false })));
                }
                let known = p.get("knownRevision").and_then(Value::as_str);
                let Some(row) = self.starmap.active_row().cloned() else {
                    return Some(Ok(json!({ "enabled": false })));
                };
                if known == Some(row.revision.as_str()) {
                    return Some(Ok(json!({
                        "enabled": true,
                        "slug": row.slug,
                        "displayName": row.display_name,
                        "spritesheetRevision": row.revision,
                        "spritesheetUnchanged": true,
                        "scale": self.starmap.pet_scale,
                    })));
                }
                let mut payload = FakeStarmapPet::sprite_payload_json(&row, self.starmap.pet_scale);
                payload["enabled"] = json!(true);
                Some(Ok(payload))
            }
            "pet.gallery" => {
                let local_only = p.get("localOnly").and_then(Value::as_bool).unwrap_or(false);
                let pets: Vec<Value> = self
                    .starmap
                    .pets
                    .iter()
                    .filter(|r| !local_only || r.installed)
                    .map(|r| {
                        json!({
                            "slug": r.slug,
                            "displayName": r.display_name,
                            "installed": r.installed,
                            "spritesheetUrl": r.spritesheet_url,
                            "curated": r.curated,
                            "generated": r.generated,
                        })
                    })
                    .collect();
                Some(Ok(json!({
                    "enabled": self.starmap.pet_enabled,
                    "active": if self.starmap.pet_enabled { self.starmap.active_pet.clone() } else { String::new() },
                    "pets": pets,
                })))
            }
            "pet.select" => {
                let slug = p["slug"].as_str().unwrap_or_default();
                let Some(row) = self.starmap.pets.iter_mut().find(|r| r.slug == slug) else {
                    return Some(Err((4004, format!("Unknown pet: {slug}"), json!({}))));
                };
                row.installed = true;
                let display_name = row.display_name.clone();
                self.starmap.pet_enabled = true;
                self.starmap.active_pet = slug.to_owned();
                let meta = self.starmap.meta_json();
                self.send(json!({
                    "jsonrpc": "2.0",
                    "method": "event",
                    "params": { "type": "pet.changed", "session_id": "", "payload": meta }
                }));
                Some(Ok(json!({
                    "ok": true,
                    "slug": slug,
                    "displayName": display_name,
                })))
            }
            "pet.remove" => {
                let slug = p["slug"].as_str().unwrap_or_default();
                let Some(row) = self.starmap.pets.iter_mut().find(|r| r.slug == slug) else {
                    return Some(Err((4004, format!("Unknown pet: {slug}"), json!({}))));
                };
                let display_name = row.display_name.clone();
                if row.generated {
                    self.starmap.pets.retain(|r| r.slug != slug);
                } else {
                    row.installed = false;
                }
                if self.starmap.active_pet == slug {
                    self.starmap.pet_enabled = false;
                    self.starmap.active_pet.clear();
                    let meta = self.starmap.meta_json();
                    self.send(json!({
                        "jsonrpc": "2.0",
                        "method": "event",
                        "params": { "type": "pet.changed", "session_id": "", "payload": meta }
                    }));
                }
                Some(Ok(json!({
                    "ok": true,
                    "slug": slug,
                    "displayName": display_name,
                })))
            }
            "pet.rename" => {
                let slug = p["slug"].as_str().unwrap_or_default();
                let name = p["name"].as_str().unwrap_or_default().trim();
                let Some(row) = self.starmap.pets.iter_mut().find(|r| r.slug == slug) else {
                    return Some(Err((4004, format!("Unknown pet: {slug}"), json!({}))));
                };
                row.display_name = name.to_owned();
                let updated_slug = row.slug.clone();
                Some(Ok(json!({
                    "ok": true,
                    "slug": updated_slug,
                    "displayName": name,
                })))
            }
            "pet.disable" => {
                self.starmap.pet_enabled = false;
                let meta = self.starmap.meta_json();
                self.send(json!({
                    "jsonrpc": "2.0",
                    "method": "event",
                    "params": { "type": "pet.changed", "session_id": "", "payload": meta }
                }));
                Some(Ok(json!({ "ok": true })))
            }
            "pet.scale" => {
                let Some(raw) = p.get("scale").and_then(Value::as_f64) else {
                    return Some(Err((4004, "scale must be a number".into(), json!({}))));
                };
                let clamped = raw.clamp(0.1, 3.0);
                self.starmap.pet_scale = clamped;
                Some(Ok(json!({ "ok": true, "scale": clamped })))
            }
            "pet.export" => {
                let slug = p["slug"].as_str().unwrap_or_default();
                let zip_b64 = super::base64_encode(b"PK\x03\x04hermes-pet");
                Some(Ok(json!({
                    "ok": true,
                    "filename": format!("{slug}.zip"),
                    "zipBase64": zip_b64,
                })))
            }
            "pet.thumb" => {
                let slug = p["slug"].as_str().unwrap_or_default();
                Some(Ok(json!({
                    "ok": true,
                    "slug": slug,
                    "dataUri": format!("data:image/png;base64,{DEMO_PNG_B64}"),
                })))
            }
            "pet.generate.status" => Some(Ok(json!({
                "available": true,
                "providers": [
                    { "name": "openrouter", "label": "OpenRouter Image", "default": true }
                ]
            }))),
            "pet.generate" => {
                let has_prompt = p.get("prompt").and_then(Value::as_str).is_some_and(|s| !s.trim().is_empty());
                let has_ref = p
                    .get("referenceImage")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.trim().is_empty());
                if !has_prompt && !has_ref {
                    return Some(Err((4004, "prompt or referenceImage is required".into(), json!({}))));
                }
                let uri = format!("data:image/png;base64,{DEMO_PNG_B64}");
                if self.starmap.emit_pet_progress {
                    self.send(json!({
                        "jsonrpc": "2.0",
                        "method": "event",
                        "params": {
                            "type": "pet.generate.progress",
                            "session_id": "",
                            "payload": { "token": "gen-tok-1", "count": 2, "index": 0, "dataUri": uri }
                        }
                    }));
                }
                Some(Ok(json!({
                    "ok": true,
                    "token": "gen-tok-1",
                    "drafts": [
                        { "index": 0, "dataUri": uri },
                        { "index": 1, "dataUri": uri },
                    ]
                })))
            }
            "pet.hatch" => {
                let name = p["name"].as_str().unwrap_or("Hatched Pet");
                let slug = "hatched-drake".to_owned();
                if self.starmap.emit_pet_progress {
                    self.send(json!({
                        "jsonrpc": "2.0",
                        "method": "event",
                        "params": {
                            "type": "pet.hatch.progress",
                            "session_id": "",
                            "payload": {
                                "event": "row",
                                "state": "idle",
                                "done": "1",
                                "total": "9"
                            }
                        }
                    }));
                }
                let new_row = FakePetRow {
                    slug: slug.clone(),
                    display_name: name.to_owned(),
                    installed: true,
                    spritesheet_url: String::new(),
                    curated: Some(false),
                    generated: true,
                    revision: "rev-hatched-1".into(),
                };
                if !self.starmap.pets.iter().any(|r| r.slug == slug) {
                    self.starmap.pets.push(new_row.clone());
                }
                let pet_payload = FakeStarmapPet::sprite_payload_json(&new_row, self.starmap.pet_scale);
                Some(Ok(json!({
                    "ok": true,
                    "slug": slug,
                    "displayName": name,
                    "warnings": [],
                    "pet": pet_payload,
                })))
            }
            "pet.cancel" => {
                if let Some(tok) = p.get("token").and_then(Value::as_str) {
                    self.starmap.pet_cancelled_tokens.push(tok.to_owned());
                }
                Some(Ok(json!({ "ok": true })))
            }
            _ => None,
        }
    }
}
