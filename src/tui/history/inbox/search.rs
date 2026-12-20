// Copyright 2026 Stoolap Contributors
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

use super::*;
use crate::store::{InboxSearchPost, Recent};
use std::ops::Range;

const LIMIT: usize = 50;

#[derive(Debug)]
pub(in crate::tui) struct Snippet {
    pub text: String,
    pub matched: Range<usize>,
}

#[derive(Debug)]
pub(in crate::tui) struct Hit {
    pub root: i64,
    pub anchor: i64,
    pub author: String,
    pub kind: String,
    pub at: Option<chrono::DateTime<chrono::Utc>>,
    pub snippet: Snippet,
    pub count: usize,
    posts: Vec<(i64, bool)>,
}

#[derive(Default)]
struct Thread {
    newest: i64,
    listed: bool,
    hit: Option<Hit>,
}

/// Look past the list's display limit. The forward pass resolves each reply's
/// root before its children and stores just the first match per conversation.
pub(in crate::tui) fn search(hub: &Hub, human: &str, clear: i64, text: &str, cancelled: impl Fn() -> bool) -> stoolap::Result<Option<Vec<Hit>>> {
    let stop = || cancelled() || hub.is_stopping();
    if stop() {
        return Ok(None);
    }
    let text = text.trim();
    if text.is_empty() {
        return Ok(Some(Vec::new()));
    }
    let Some(bounds) = hub.read_until(stop, |s| {
        let through = s.last_ids()?.0;
        let mut waiting = Vec::new();
        s.waiting_for(human, &mut waiting)?;
        Ok::<_, stoolap::Error>((through, waiting.into_iter().map(|post| post.id).collect::<HashSet<_>>()))
    }) else {
        return Ok(None);
    };
    let (through, waiting) = bounds?;
    let query = Query::new(text);
    let mut links = HashMap::new();
    let mut threads = HashMap::<i64, Thread>::new();
    let mut after = clear;
    while after < through {
        let page = hub.read_until(stop, |s| {
            s.inbox_search_page(after, through, |post| {
                if stop() {
                    return false;
                }
                let waits = waiting.contains(&post.id);
                let link = if post.author == SYSTEM {
                    if !waits {
                        return true;
                    }
                    // A review notice is its own inbox row, not a reply.
                    Link { root: post.id, mine: false, to_me: false }
                } else {
                    Link::post(&links, post.id, post.author, post.body, human)
                };
                let thread = threads.entry(link.root).or_default();
                thread.newest = post.id;
                let withdrawn = post.kind == "plan" && (post.step == "plan.cancelled" || post.step.starts_with("plan.replaced:"));
                thread.listed |= waits || (link.to_me && !withdrawn);
                if let Some(hit) = &mut thread.hit {
                    if query.matches(&post) {
                        hit.count += 1;
                    }
                } else if let Some(snippet) = query.snippet(&post) {
                    thread.hit = Some(Hit {
                        root: link.root,
                        anchor: post.id,
                        author: post.author.to_owned(),
                        kind: post.kind.to_owned(),
                        at: post.at,
                        snippet,
                        count: 1,
                        posts: if post.author == SYSTEM { vec![(post.id, false)] } else { Vec::new() },
                    });
                }
                if post.author != SYSTEM {
                    links.insert(post.id, link);
                }
                true
            })
        });
        let Some(page) = page else { return Ok(None) };
        let Some(next) = page? else { break };
        after = next;
    }

    if stop() {
        return Ok(None);
    }
    let mut hits: Vec<_> = threads.into_values().filter(|t| t.listed).filter_map(|t| Some((t.newest, t.hit?))).collect();
    hits.sort_unstable_by_key(|(newest, _)| std::cmp::Reverse(*newest));
    hits.truncate(LIMIT);
    let mut hits: Vec<_> = hits.into_iter().map(|(_, hit)| hit).collect();
    let indexes: HashMap<_, _> = hits.iter().enumerate().map(|(i, hit)| (hit.root, i)).collect();
    for (id, link) in links {
        if stop() {
            return Ok(None);
        }
        if let Some(&i) = indexes.get(&link.root) {
            hits[i].posts.push((id, link.to_me));
        }
    }
    for hit in &mut hits {
        hit.posts.sort_unstable_by_key(|&(id, _)| id);
    }
    Ok((!stop()).then_some(hits))
}

impl Hit {
    /// Only opening a result reads the full posts. The short lock per batch
    /// keeps other session users moving, even for a long conversation.
    pub(in crate::tui) fn load(&self, hub: &Hub, cancelled: impl Fn() -> bool) -> stoolap::Result<Option<Vec<(Recent, bool)>>> {
        let stop = || cancelled() || hub.is_stopping();
        let mut posts = Vec::with_capacity(self.posts.len());
        for batch in self.posts.chunks(256) {
            let ids: Vec<_> = batch.iter().map(|&(id, _)| id).collect();
            let Some(result) = hub.read_until(stop, |s| {
                s.inbox_posts(&ids, |post| {
                    let to_me = batch.binary_search_by_key(&post.id, |&(id, _)| id).is_ok_and(|i| batch[i].1);
                    posts.push((post, to_me));
                    !stop()
                })
            }) else {
                return Ok(None);
            };
            result?;
            if stop() {
                return Ok(None);
            }
        }
        Ok(Some(posts))
    }
}

struct Query {
    folded: String,
    number: Option<i64>,
}

fn fold_char(c: char) -> std::char::ToLowercase {
    match c {
        'I' => 'ı',
        'İ' => 'i',
        _ => c,
    }
    .to_lowercase()
}

fn fold(text: &str) -> String {
    if text.is_ascii() && !text.as_bytes().contains(&b'I') {
        return text.to_ascii_lowercase();
    }
    let mut folded = String::with_capacity(text.len());
    folded.extend(text.chars().flat_map(fold_char));
    folded
}

impl Query {
    fn new(text: &str) -> Self {
        let digits = text.strip_prefix('#').unwrap_or(text);
        let number = digits.bytes().all(|b| b.is_ascii_digit()).then(|| digits.parse().ok()).flatten();
        Self { folded: fold(text), number }
    }

    fn range(&self, text: &str) -> Option<Range<usize>> {
        if let Some(id) = self.number {
            let bytes = text.as_bytes();
            let digits = id.to_string();
            return text.match_indices(&digits).find_map(|(start, _)| {
                let end = start + digits.len();
                if start.checked_sub(1).is_some_and(|i| bytes[i].is_ascii_digit()) || bytes.get(end).is_some_and(u8::is_ascii_digit) {
                    return None;
                }
                let hash = start.checked_sub(1).filter(|&i| bytes[i] == b'#');
                if self.folded.starts_with('#') && hash.is_none() {
                    return None;
                }
                Some(hash.unwrap_or(start)..end)
            });
        }
        if text.is_ascii() && !text.as_bytes().contains(&b'I') {
            let start = text.to_ascii_lowercase().find(&self.folded)?;
            return Some(start..start + self.folded.len());
        }
        let start = fold(text).find(&self.folded)?;
        let end = start + self.folded.len();
        let mut offset = 0;
        let mut from = 0;
        for (i, c) in text.char_indices() {
            if offset <= start {
                from = i;
            }
            offset += fold_char(c).map(char::len_utf8).sum::<usize>();
            if offset >= end {
                return Some(from..i + c.len_utf8());
            }
        }
        None
    }

    fn body(&self, post: &InboxSearchPost<'_>) -> Option<Snippet> {
        let (text, range) = self.body_match(post)?;
        Some(excerpt(&text, range))
    }

    fn body_match(&self, post: &InboxSearchPost<'_>) -> Option<(String, Range<usize>)> {
        let body = tsp::unheaded(post.body);
        // Search stored text, not the synthetic redaction marker. Never
        // publish a match or its count unless it is also visible after masking.
        self.range(body)?;
        let text = secrets::mask(body);
        let mut offset = 0;
        let range = text.split(secrets::HIDDEN).find_map(|part| {
            let start = offset;
            offset += part.len() + secrets::HIDDEN.len();
            self.range(part).map(|range| start + range.start..start + range.end)
        })?;
        Some((text, range))
    }

    fn matches(&self, post: &InboxSearchPost<'_>) -> bool {
        self.number.is_some_and(|id| post.id == id || post.task == Some(id))
            || self.range(post.author).is_some()
            || self.range(post.kind).is_some()
            || self.body_match(post).is_some()
    }

    fn snippet(&self, post: &InboxSearchPost<'_>) -> Option<Snippet> {
        if let Some(hit) = self.body(post) {
            return Some(hit);
        }
        for text in [post.author, post.kind] {
            if let Some(range) = self.range(text) {
                return Some(excerpt(text, range));
            }
        }
        let id = self.number?;
        let label = if post.id == id {
            "Message"
        } else if post.task == Some(id) {
            "Task"
        } else {
            return None;
        };
        let text = format!("{label} #{id}");
        let matched = label.len() + 1..text.len();
        Some(Snippet { text, matched })
    }
}

fn excerpt(text: &str, range: Range<usize>) -> Snippet {
    let left = text[..range.start].char_indices().rev().nth(28).map_or(0, |(i, c)| i + c.len_utf8());
    let right = text[range.end..].char_indices().nth(96).map_or(text.len(), |(i, _)| range.end + i);
    let mut out = String::new();
    if left > 0 {
        out.push('…');
    }
    let start = out.len() + range.start - left;
    out.push_str(&text[left..right].replace(['\n', '\r', '\t'], " "));
    if right < text.len() {
        out.push('…');
    }
    Snippet { text: out, matched: start..start + range.len() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn results(hub: &Hub, clear: i64, query: &str) -> Vec<Hit> {
        search(hub, "robin", clear, query, || false).unwrap().unwrap()
    }

    #[test]
    fn finds_and_loads_pending_plans_and_task_reviews_without_mentions() {
        let app = App::offline(&["alice", "bob"]);
        app.hub.set_person("robin");
        let about = About { step: Some("plan.review".into()), whom: Some("bob".into()), ..About::default() };
        let plan = app.hub.post_about("alice", "plan", "1. Test the lexer.", &about).unwrap();
        assert!(crate::runtime::server::review_plan(&app.hub, "bob", plan, true, false, "Checked", &[], &[], None, &mut String::new()).unwrap());
        app.hub
            .write(|s| {
                let mut note = String::new();
                s.add_task(7, "Lexer", "alice", None, None)?;
                s.claim(7, "alice", &mut note)?;
                s.done(7, "alice", Some("x"), Some("robin"), &mut note).map(drop)
            })
            .unwrap();
        let about = About { whom: Some("robin".into()), ..About::of("alice", Some(7), Some("done.review")) };
        let review = app.hub.post_about(SYSTEM, "done", "@alice finished task 7 (x); @robin reviews it", &about).unwrap();
        app.hub.post(SYSTEM, "done", "Unrelated notice about task 7").unwrap();
        for (query, expected) in [("Test the lexer", plan), ("7", review)] {
            let hits = results(&app.hub, 0, query);
            assert_eq!(hits.iter().map(|hit| hit.anchor).collect::<Vec<_>>(), [expected]);
            let posts = hits[0].load(&app.hub, || false).unwrap().unwrap();
            assert_eq!(posts.iter().map(|(post, _)| post.id).collect::<Vec<_>>(), [expected]);
        }
    }

    #[test]
    fn searches_full_threads_by_text_sender_kind_and_number() {
        let app = App::offline(&["alice", "bob"]);
        let root = app.hub.post("alice", "say", "@robin Başlangıç").unwrap();
        let reply = app.hub.post("bob", "plan", &format!("@alice re #{root}: İlk ayrıntı: İNCİ ile konuş")).unwrap();
        let latest = app.hub.post("alice", "say", &format!("@bob re #{reply}: Son yanıt")).unwrap();
        let task = latest + 1;
        app.hub.write(|s| s.post(task, "alice", "say", "@robin Delivery", &About { task: Some(2741), ..About::default() })).unwrap();
        app.hub.write(|s| s.post(task + 1, SYSTEM, "task", "Unlisted system task #2741", &About::default())).unwrap();
        app.hub.write(|s| s.post(task + 2, "alice", "say", "@eve Unlisted 2741", &About::default())).unwrap();
        let needle = results(&app.hub, 0, "inci");
        let [hit] = needle.as_slice() else { panic!("{needle:?}") };
        assert_eq!((hit.root, hit.anchor, hit.count), (root, reply, 1));
        assert_eq!((&hit.author[..], &hit.kind[..]), ("bob", "plan"));
        assert!(hit.at.is_some());
        assert_eq!(&hit.snippet.text[hit.snippet.matched.clone()], "İNCİ");
        let thread = hit.load(&app.hub, || false).unwrap().unwrap();
        assert_eq!(thread.iter().map(|(p, to_me)| (p.id, *to_me)).collect::<Vec<_>>(), [(root, true), (reply, false), (latest, false)]);
        assert_eq!(results(&app.hub, 0, "ALİCE")[1].count, 2);
        assert_eq!(results(&app.hub, 0, "bOb")[0].anchor, reply);
        assert_eq!(results(&app.hub, 0, "plan")[0].anchor, reply);
        assert_eq!(results(&app.hub, 0, &format!("#{reply}"))[0].anchor, reply);
        assert_eq!(results(&app.hub, 0, "2741")[0].anchor, task);
        assert!(results(&app.hub, 0, "274").is_empty());
        assert!(results(&app.hub, 0, "ıncı").is_empty());
        assert!(results(&app.hub, 0, "does not occur").is_empty());
    }

    #[test]
    fn limits_results_by_newest_post_while_anchoring_the_oldest_match() {
        let app = App::offline(&["alice"]);
        app.hub
            .write(|s| {
                for id in 1..=320 {
                    s.post(id, "alice", "say", "@robin Common phrase", &About::default())?;
                }
                s.post(321, "alice", "say", "@alice re #1: No match in the latest reply", &About::default())?;
                s.post(322, "alice", "say", "@alice re #1: Common phrase also here", &About::default())?;
                s.post(323, "alice", "say", "@alice re #2: Latest without it", &About::default())
            })
            .unwrap();
        let hits = results(&app.hub, 0, "common phrase");
        assert_eq!(hits.len(), LIMIT);
        assert_eq!((hits[0].anchor, hits[0].count), (2, 1));
        assert_eq!((hits[1].anchor, hits[1].count), (1, 2));
        assert_eq!(hits[2].anchor, 320);
        assert_eq!(hits[49].anchor, 273);
    }

    #[test]
    fn respects_clear_visibility_and_secret_masking() {
        let app = App::offline(&["alice"]);
        let old = app.hub.post("alice", "say", "@robin Old discussion").unwrap();
        app.hub.post("alice", "say", &format!("@alice re #{old}: Reply after clear")).unwrap();
        let body = "@robin token sk-ant-SecretTest123456789012345678901234567890";
        let secret = app.hub.post("alice", "say", body).unwrap();
        app.hub
            .write(|s| s.post(secret + 1, "alice", "plan", "@robin Withdrawn plan", &About { step: Some("plan.cancelled".into()), ..About::default() }))
            .unwrap();
        assert!(results(&app.hub, old, "after clear").is_empty());
        assert!(results(&app.hub, 0, "withdrawn").is_empty());
        assert!(results(&app.hub, 0, "SecretTest1234").is_empty());
        assert!(results(&app.hub, 0, "secret").is_empty());
        let hits = results(&app.hub, 0, "token");
        assert_eq!(hits[0].anchor, secret);
        assert_eq!(hits[0].snippet.text, "@robin token sk-ant-…[secret]");
    }

    #[test]
    fn cancels_before_search_during_search_and_while_opening_a_hit() {
        let app = App::offline(&["alice"]);
        app.hub
            .write(|s| {
                for id in 1..=320 {
                    s.post(id, "alice", "say", "@robin Find me", &About::default())?;
                }
                Ok::<_, stoolap::Error>(())
            })
            .unwrap();
        assert!(search(&app.hub, "robin", 0, "find", || true).unwrap().is_none());
        let checks = Cell::new(0);
        assert!(
            search(&app.hub, "robin", 0, "find", || {
                checks.set(checks.get() + 1);
                checks.get() >= 280
            })
            .unwrap()
            .is_none()
        );
        let hit = results(&app.hub, 0, "find").pop().unwrap();
        assert!(hit.load(&app.hub, || true).unwrap().is_none());
        let checks = Cell::new(0);
        assert!(
            hit.load(&app.hub, || {
                checks.set(checks.get() + 1);
                checks.get() >= 3
            })
            .unwrap()
            .is_none()
        );
    }

    #[test]
    #[ignore]
    fn inbox_search_latency() {
        let count = std::env::var("COLLAB_INBOX_SEARCH_POSTS").unwrap().parse::<i64>().unwrap();
        let notices = std::env::var("COLLAB_INBOX_SEARCH_NOTICES").unwrap().parse::<i64>().unwrap();
        let app = App::offline(&["alice", "bob"]);
        let padding =
            "The project notes describe a new layout, the browser checks and the existing rules. This conversation uses sample text, not group content. "
                .repeat(3);
        app.hub
            .write(|s| {
                for id in 1..=count {
                    let author = if id % count < notices { SYSTEM } else { "alice" };
                    let body = if id % 17 == 0 { format!("@robin zebracases {padding}") } else { format!("@bob {padding}") };
                    s.post(id, author, "say", &body, &About::default())?;
                }
                Ok::<_, stoolap::Error>(())
            })
            .unwrap();
        for query in ["e", "zebracases"] {
            assert_eq!(results(&app.hub, 0, query).len(), LIMIT);
            let mut samples = Vec::new();
            for _ in 0..7 {
                let start = Instant::now();
                assert_eq!(results(&app.hub, 0, query).len(), LIMIT);
                samples.push(start.elapsed().as_secs_f64() * 1_000.0);
            }
            samples.sort_by(f64::total_cmp);
            println!("{count} posts ({notices} notices), {query:?}: {:.1} ms ({:.1}–{:.1})", samples[3], samples[0], samples[6]);
        }
    }
}
