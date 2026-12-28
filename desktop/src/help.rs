//! The guides that the macOS Help menu searches: one topic for each guide and one for each of its `##` sections.
//!
//! `tests/site_help.rs` also compiles this file, so that the site check can compare the topics with the
//! site's own search index. Use only `std` here.

/// The guides in the order of `docs/_data/documentation.yml`.
const GUIDES: &[(&str, &str)] = &[
    ("desktop", include_str!("../../docs/desktop.md")),
    ("browser", include_str!("../../docs/browser.md")),
    ("providers-and-sign-in", include_str!("../../docs/providers-and-sign-in.md")),
    ("roles-and-plans", include_str!("../../docs/roles-and-plans.md")),
    ("docker", include_str!("../../docs/docker.md")),
    ("screens-and-shells", include_str!("../../docs/screens-and-shells.md")),
    ("repository-trust", include_str!("../../docs/repository-trust.md")),
    ("commands-and-keys", include_str!("../../docs/commands-and-keys.md")),
    ("member-tools", include_str!("../../docs/member-tools.md")),
    ("browser-tool", include_str!("../../docs/browser-tool.md")),
    ("mcp-servers", include_str!("../../docs/mcp-servers.md")),
    ("data-and-maintenance", include_str!("../../docs/data-and-maintenance.md")),
    ("openai-usage", include_str!("../../docs/openai-usage.md")),
    ("verification", include_str!("../../docs/verification.md")),
];

pub(crate) struct Topic {
    /// As the Help menu shows it. A section also names its guide.
    pub(crate) title: String,
    /// The address on the site, without the site's own part.
    pub(crate) path: String,
    /// The guide's title or the section's heading, in lower case.
    name: String,
    /// The text and the guide's title, in lower case.
    text: String,
    section: bool,
}

pub(crate) fn topics() -> Vec<Topic> {
    let mut topics = Vec::new();
    for &(file, source) in GUIDES {
        read(file, source, &mut topics);
    }
    topics
}

fn read(file: &str, source: &str, topics: &mut Vec<Topic>) {
    let (head, body) = source.trim_start_matches("---").split_once("---").unwrap_or_default();
    let guide = head.lines().find_map(|line| line.strip_prefix("title: ")).unwrap_or(file);
    let mut topic = Topic { title: guide.to_owned(), path: format!("{file}.html"), name: guide.to_lowercase(), text: guide.to_lowercase(), section: false };
    let mut code = false;
    for line in body.lines() {
        if line.starts_with("```") {
            code = !code;
        } else if let Some(heading) = line.strip_prefix("## ").filter(|_| !code) {
            let section = Topic {
                title: format!("{guide}: {heading}"),
                path: format!("{file}.html#{}", id(heading)),
                name: heading.to_lowercase(),
                text: guide.to_lowercase(),
                section: true,
            };
            topics.push(std::mem::replace(&mut topic, section));
        } else if !line.starts_with("{%") {
            topic.text.push('\n');
            topic.text.push_str(&without_addresses(line).to_lowercase());
        }
    }
    topics.push(topic);
}

/// The ID that the site gives a heading.
fn id(heading: &str) -> String {
    heading.to_lowercase().chars().filter(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_')).map(|c| if c == ' ' { '-' } else { c }).collect()
}

/// A Markdown line without the addresses of its links: the page does not show them.
fn without_addresses(line: &str) -> String {
    let mut parts = line.split("](");
    let mut text = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        text.push_str(part.split_once(')').map_or(part, |(_, rest)| rest));
    }
    text
}

/// The places in `topics` of those that have every word of `query`, best first. A word in the title
/// counts before one in the text, and a guide before a section.
pub(crate) fn search(topics: &[Topic], query: &str, limit: usize) -> Vec<usize> {
    let query = query.to_lowercase();
    let words: Vec<_> = query.split_whitespace().collect();
    if words.is_empty() {
        return Vec::new();
    }
    let mut found: Vec<_> = topics
        .iter()
        .enumerate()
        .filter(|(_, topic)| words.iter().all(|word| topic.name.contains(word) || topic.text.contains(word)))
        .map(|(place, topic)| (words.iter().filter(|word| topic.name.contains(**word)).count(), topic.section, place))
        .collect();
    found.sort_by_key(|&(in_name, section, place)| (std::cmp::Reverse(in_name), section, place));
    found.into_iter().take(limit).map(|(_, _, place)| place).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn titles(query: &str, limit: usize) -> Vec<String> {
        let topics = topics();
        search(&topics, query, limit).into_iter().map(|place| topics[place].title.clone()).collect()
    }

    #[test]
    fn help_topics_name_each_guide_of_the_site_once_and_hold_no_markup() {
        let topics = topics();
        let listed: Vec<_> =
            include_str!("../../docs/_data/documentation.yml").lines().filter_map(|line| line.trim_start().strip_prefix("- path: /")).collect();
        let guides: Vec<_> = topics.iter().filter(|topic| !topic.section).map(|topic| topic.path.as_str()).collect();
        assert_eq!(guides, listed);
        for topic in &topics {
            assert!(listed.contains(&topic.path.split('#').next().unwrap()), "{}", topic.path);
            assert!(!topic.title.contains(['<', '>', '{', '}', '`', '*', '[', ']']), "{}", topic.title);
            assert_eq!(topics.iter().filter(|other| other.path == topic.path).count(), 1, "{} is there twice", topic.path);
        }
    }

    #[test]
    fn help_search_needs_every_word() {
        assert!(titles("tab window", 100).contains(&"Desktop app: Tabs".to_owned()));
        assert!(titles("tab zzzznotaword", 100).is_empty());
    }

    #[test]
    fn help_search_ignores_case() {
        assert!(!titles("docker", 100).is_empty());
        assert_eq!(titles("DOCKER", 100), titles("docker", 100));
    }

    #[test]
    fn help_search_puts_a_title_before_a_text() {
        let found = titles("docker", 100);
        assert_eq!(found[..2], ["Projects in Docker", "Desktop app: Start in Docker"]);
        assert!(found[2..].contains(&"Projects in Docker: Limits".to_owned()));
        assert_eq!(titles("docker", 2), found[..2]);
    }

    #[test]
    fn help_search_finds_nothing_for_an_empty_query() {
        assert!(titles("", 100).is_empty());
        assert!(titles(" \t", 100).is_empty());
    }

    #[test]
    fn help_search_leaves_out_link_addresses_and_release_notes() {
        let mut topics = Vec::new();
        read("sample", "---\ntitle: Sample\n---\n# Sample\n{% include hidden.html %}\nSee [one](first.md) and [two](second.md).\n", &mut topics);
        assert_eq!(topics[0].text, "sample\n\n# sample\nsee [one and [two.");
    }

    /// The site check compares this list with the search index that the site has.
    #[test]
    fn site_help_topics() {
        let topics = topics();
        assert!(topics.iter().any(|topic| topic.section));
        if let Some(dir) = std::env::var_os("COLLAB_SITE_RECORDINGS") {
            let lines: String = topics.iter().map(|topic| format!("{}\t{}\n", topic.path, topic.title)).collect();
            std::fs::write(std::path::Path::new(&dir).join("help-topics.tsv"), lines).unwrap();
        }
    }
}
