//! A live reply put back the way the gateway stored it.
//!
//! The gateway can lose newlines from a reply it streams. `_fire_stream_delta`
//! (`agent/stream_delivery.py`) strips the leading newlines of a model response's first delta and
//! drops a delta left empty, and it takes every delta for the first until a viewer has taken one:
//! only a delta a viewer took is recorded (`_record_streamed_assistant_text`), and the session's
//! stream reports none taken while no viewer is attached (`gateway/session_events.py` `publish`;
//! the frames still reach the app through the replay ring). Until then every delta loses its
//! leading newlines and one that was only newlines is gone, so a table's rows run together and a
//! list sticks to the sentence before it. The stored reply, and a history load, keep them all.
//!
//! The gateway also hands the reply whole: `message.complete`'s `text` is the turn's last model
//! response (think blocks removed, trimmed; `agent/turn_final_response.py`), and a
//! `message.interim` is one response sealed mid-turn. A live segment takes that text only where it
//! is the same reply but for whitespace, so only whitespace ever changes: other words, an interim
//! already shown, or text the stream held back (reasoning, recalled context) never come in here.

/// What a live reply segment (`streamed`) should read once the gateway hands its own text of it
/// (`final_text`: `message.complete`'s text, or a `message.interim` it reports as streamed). That
/// text may be the segment itself, the end of it (the segment also holds an earlier response) or
/// longer than it (a turn's whole reply, the segment being its end). From the first character
/// they share, the gateway's text replaces the segment; what comes before stays as streamed.
/// `None` when the two differ in more than whitespace, or either is blank: the streamed text stays.
#[uniffi::export]
pub fn reconcile_streamed_reply(streamed: String, final_text: String) -> Option<String> {
    let tail = shared_tail(&streamed, &final_text)?;
    Some(tail.join(&streamed, &final_text))
}

/// A `message.interim` the gateway reports as not streamed (`already_streamed` false) that is the
/// segment the app streamed after all, whitespace aside: the text that segment should read, so the
/// interim is not shown a second time. The gateway judges by the deltas a viewer took, so a stream
/// that reached the app through the replay ring does not count. Unlike a final text, an interim
/// longer than the segment is `None`: the part the segment lacks was never shown.
#[uniffi::export]
pub fn reconcile_unstreamed_interim(streamed: String, interim: String) -> Option<String> {
    let tail = shared_tail(&streamed, &interim)?;
    (!tail.text_longer).then(|| tail.join(&streamed, &interim))
}

/// The visible characters (whitespace aside) two texts end with, when all of one's lie in it.
struct SharedTail {
    /// Byte of the streamed text where the shared characters start.
    streamed_at: usize,
    /// Byte of the gateway's text where they start.
    text_at: usize,
    /// The gateway's text has visible characters before them (the segment is its end).
    text_longer: bool,
}

impl SharedTail {
    fn join(&self, streamed: &str, text: &str) -> String {
        let mut out = String::with_capacity(self.streamed_at + text.len() - self.text_at);
        out.push_str(&streamed[..self.streamed_at]);
        out.push_str(&text[self.text_at..]);
        out
    }
}

/// Reads both texts' visible characters from the end: `None` at the first that differs, or when
/// either text has none. One pass, no copy.
fn shared_tail(streamed: &str, text: &str) -> Option<SharedTail> {
    let mut ours = streamed.char_indices().rev().filter(|(_, c)| !c.is_whitespace());
    let mut theirs = text.char_indices().rev().filter(|(_, c)| !c.is_whitespace());
    let (mut streamed_at, mut text_at) = (None, None);
    loop {
        match (ours.next(), theirs.next()) {
            (Some((i, a)), Some((j, b))) => {
                if a != b {
                    return None;
                }
                (streamed_at, text_at) = (Some(i), Some(j));
            }
            (_, theirs_left) => {
                return Some(SharedTail {
                    streamed_at: streamed_at?,
                    text_at: text_at?,
                    text_longer: theirs_left.is_some(),
                });
            }
        }
    }
}
