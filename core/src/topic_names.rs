//! Names for a Telegram forum group's topics, kept in Hermes's own settings.
//!
//! The gateway names a group topic only from `platforms.telegram.extra.group_topics` in its config
//! (`plugins/platforms/telegram/adapter.py` `_resolve_topic_binding`; the shape is in
//! `website/docs/user-guide/messaging/telegram.md`). The Bot API cannot look a topic up by id and the
//! gateway stores no name it sees, so that list is the one place a name can live. The app reads it
//! with `GET /api/config` and writes it back whole with `PUT /api/config`
//! (`hermes_cli/web_routers/config_env.py`), which deep-merges maps but replaces lists: every chat,
//! topic and key the app does not change is sent back as it was.

use std::collections::HashSet;

use serde_json::{json, Value};

use crate::models::TopicName;

/// The saved config, without defaults (`include_defaults=false` reads the file as written).
pub(crate) const CONFIG_READ_PATH: &str = "/api/config?include_defaults=false";
pub(crate) const CONFIG_WRITE_PATH: &str = "/api/config";

/// `platforms.telegram.extra.group_topics` of a config; `Null` when unset.
pub(crate) fn group_topics(config: &Value) -> Value {
    config.pointer("/platforms/telegram/extra/group_topics").cloned().unwrap_or(Value::Null)
}

/// The `PUT /api/config` body that replaces `group_topics` and nothing else.
pub(crate) fn config_update(group_topics: Value) -> Value {
    json!({ "config": { "platforms": { "telegram": { "extra": { "group_topics": group_topics } } } } })
}

/// The chat entries of `group_topics` in list form; the legacy `{"-100…": [topics]}` map, which the
/// gateway also reads, becomes one entry per chat.
fn entries(group_topics: &Value) -> Vec<Value> {
    match group_topics {
        Value::Array(list) => list.iter().filter(|e| e.is_object()).cloned().collect(),
        Value::Object(map) => map.iter().map(|(chat_id, topics)| json!({ "chat_id": chat_id, "topics": topics })).collect(),
        _ => Vec::new(),
    }
}

/// A chat or topic id written as text or as a number; blank is none.
fn id_text(v: Option<&Value>) -> Option<String> {
    match v? {
        Value::String(s) => Some(s.trim().to_owned()).filter(|s| !s.is_empty()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// Ids are written back as numbers, as the docs write them, when they are numbers.
fn id_value(id: &str) -> Value {
    id.parse::<i64>().map(Value::from).unwrap_or_else(|_| Value::from(id))
}

/// Every named topic in `group_topics`. Only a chat's first entry counts, as the gateway reads it.
pub fn topic_names(group_topics: &Value) -> Vec<TopicName> {
    let mut seen = HashSet::new();
    let mut names = Vec::new();
    for entry in entries(group_topics) {
        let Some(chat_id) = id_text(entry.get("chat_id")) else { continue };
        if !seen.insert(chat_id.clone()) {
            continue;
        }
        for topic in entry.get("topics").and_then(Value::as_array).into_iter().flatten() {
            let name = topic.get("name").and_then(Value::as_str).map(str::trim).filter(|n| !n.is_empty());
            if let (Some(thread_id), Some(name)) = (id_text(topic.get("thread_id")), name) {
                names.push(TopicName { chat_id: chat_id.clone(), thread_id, name: name.to_owned() });
            }
        }
    }
    names
}

/// `group_topics` with one topic's name set, or removed when `name` is blank, in list form. A
/// topic's skill and any other keys stay; a topic left with nothing but its id is dropped, and so is
/// a chat entry left with no topics and nothing else.
pub fn with_topic_name(group_topics: &Value, chat_id: &str, thread_id: &str, name: &str) -> Value {
    let name = name.trim();
    let mut list = entries(group_topics);
    let index = match list.iter().position(|e| id_text(e.get("chat_id")).as_deref() == Some(chat_id)) {
        Some(index) => index,
        None if name.is_empty() => return Value::Array(list),
        None => {
            list.push(json!({ "chat_id": id_value(chat_id), "topics": [] }));
            list.len() - 1
        }
    };
    let mut topics = list[index].get("topics").and_then(Value::as_array).cloned().unwrap_or_default();
    match topics.iter().position(|t| id_text(t.get("thread_id")).as_deref() == Some(thread_id)) {
        Some(at) if !name.is_empty() => topics[at]["name"] = json!(name),
        Some(at) => {
            if let Some(topic) = topics[at].as_object_mut() {
                topic.remove("name");
                if topic.keys().all(|k| k == "thread_id") {
                    topics.remove(at);
                }
            }
        }
        None if !name.is_empty() => topics.push(json!({ "thread_id": id_value(thread_id), "name": name })),
        None => {}
    }
    let only_topics = list[index].as_object().is_some_and(|e| e.keys().all(|k| k == "chat_id" || k == "topics"));
    if topics.is_empty() && only_topics {
        list.remove(index);
    } else {
        list[index]["topics"] = Value::Array(topics);
    }
    Value::Array(list)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(v: &Value) -> Vec<(String, String, String)> {
        topic_names(v).into_iter().map(|t| (t.chat_id, t.thread_id, t.name)).collect()
    }

    #[test]
    fn names_are_read_from_both_shapes_the_gateway_accepts() {
        let config = json!({ "platforms": { "telegram": { "extra": { "group_topics": [
            { "chat_id": -1001, "topics": [{ "name": "Ops", "thread_id": 5 }, { "thread_id": 6, "skill": "x" }] },
            { "chat_id": "-1001", "topics": [{ "name": "Ignored", "thread_id": 7 }] },
        ] } } } });
        assert_eq!(names(&group_topics(&config)), vec![("-1001".into(), "5".into(), "Ops".into())]);
        let legacy = json!({ "-1002": [{ "thread_id": 12, "name": " Sales " }] });
        assert_eq!(names(&legacy), vec![("-1002".into(), "12".into(), "Sales".into())]);
        assert!(names(&group_topics(&json!({}))).is_empty());
    }

    #[test]
    fn naming_a_topic_keeps_everything_else_and_clearing_it_tidies_up() {
        let start = json!([
            { "chat_id": -1001, "topics": [{ "thread_id": 5, "skill": "software-development" }] },
            { "chat_id": -1002, "topics": [{ "thread_id": 9, "name": "Other" }] },
        ]);
        let named = with_topic_name(&start, "-1001", "5", "Engineering");
        assert_eq!(named[0]["topics"][0], json!({ "thread_id": 5, "skill": "software-development", "name": "Engineering" }));
        assert_eq!(named[1], start[1]);

        let added = with_topic_name(&named, "-1003", "779", "Docker");
        assert_eq!(added[2], json!({ "chat_id": -1003, "topics": [{ "thread_id": 779, "name": "Docker" }] }));

        // Clearing keeps the skill binding, and drops a topic or chat left with nothing.
        let cleared = with_topic_name(&added, "-1001", "5", "  ");
        assert_eq!(cleared[0]["topics"][0], json!({ "thread_id": 5, "skill": "software-development" }));
        let cleared = with_topic_name(&cleared, "-1003", "779", "");
        assert_eq!(cleared.as_array().map(Vec::len), Some(2));
        assert_eq!(with_topic_name(&Value::Null, "-1", "2", ""), json!([]));
    }
}
