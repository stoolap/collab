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

//! Help entries in reading order. A command also gives its slash picker position.

// Rust and the Web read the same literal. Expand whole hints at compile time.
macro_rules! deny_shortcut {
    ($before:literal, $after:literal) => {
        concat!($before, include!(concat!(env!("CARGO_MANIFEST_DIR"), "/web/src/tsp/kinds/deny-shortcut.json")), $after)
    };
}
pub(crate) use deny_shortcut;

const DENY_SHORTCUT: &str = deny_shortcut!("", "");
pub(super) const DENY_KEY: char = DENY_SHORTCUT.as_bytes()["Ctrl+".len()].to_ascii_lowercase() as char;

#[derive(Clone, Copy)]
pub(crate) struct Words {
    pub short: &'static str,
    pub detail: &'static str,
}

const fn words(short: &'static str, detail: &'static str) -> Words {
    Words { short, detail }
}

type KeyGroup = (&'static str, &'static str, &'static [(&'static [&'static str], Words)]);

pub(crate) const KEYS: &[KeyGroup] = &[
    (
        "Writing",
        "Write, send and find your messages.",
        &[
            (&["enter"], words("Send to the group", "@name sends only to that member. !@name delivers it now.")),
            (&["alt+enter", "ctrl+j"], words("Add a new line", "")),
            (&["$"], words("Run a shell command in the main checkout", "No member spend. /stop $ ends it.")),
            (&["paste"], words("Paste an image path for members to open", ".png, .jpg, .gif, .webp")),
            (&["ctrl+z"], words("Undo in the draft", "⌘Z on a Mac.")),
            (&["ctrl+shift+z"], words("Redo in the draft", "Shift+⌘Z on a Mac. Alt+Z in Tern and a terminal.")),
            (&["up", "down"], words("Browse what you sent", "Past the newest: your draft.")),
            (&["ctrl+r"], words("Search sent messages", "Enter takes the pick. Esc restores your draft.")),
            (&["alt+up"], words("Take back your newest message to edit", "Only while no member has it.")),
            (&["tab"], words("Take the / or @ pick", "Double-click also takes it. Type /skill-name for a member's skill.")),
            (&["esc"], words("Close a panel or clear the draft", "With an empty draft, Web and Tern show everyone.")),
        ],
    ),
    (
        "Panels",
        "Open panels and change what you see.",
        &[
            (&["ctrl+t"], words("Open the task board", "The pill over the composer also opens it.")),
            (&["ctrl+o"], words("Open the members list", "Click a tray card for a closer look.")),
            (&["ctrl+p"], words("Open or close My messages", "Shows the posts to you.")),
            (&["ctrl+g"], words("Jump to the oldest message for you", "In Tern, edit your draft if it has text.")),
            (&["ctrl+f"], words("Change whose messages you see", "Show everything, only the group, or one member.")),
            (&["ctrl+d"], words("Ask to close when the draft is empty", "Press again to close. Esc goes back.")),
        ],
    ),
    (
        "A member asks",
        "Answer a member's tool permission request.",
        &[(&["ctrl+y"], words("Allow once", "")), (&["ctrl+a"], words("Always allow, if the card offers it", "")), (&[DENY_SHORTCUT], words("Deny", ""))],
    ),
];

type Command = (usize, &'static str, Words);

pub(super) const COMMAND_GROUPS: &[(&str, &str, &[Command])] = &[
    (
        "Group",
        "See what the group is doing and save its work.",
        &[
            (0, "/help", words("Show commands and keys", "")),
            (1, "/status", words("Show member state, model and context", "")),
            (6, "/recap", words("Show what changed since your last message", "What merged, runs or waits for you.")),
            (33, "/usage", words("Show spending, limits, turns and context", "Group spending and limits, daily turns and each member's context.")),
            (32, "/uses", words("Show local command and button counts", "Never-used commands come last.")),
            (34, "/tape", words("Show tools and task stages in time", "Select a member's name to open its stream.")),
            (35, "/web", words("Open this group in a browser", "")),
            (43, "/browser-sites", words("List saved browser site approvals", "Add revoke ORIGIN to remove an approval for this project.")),
            (5, "/copy", words("Copy a recent message or a part of it", "Copy a code block, command, sha or link.")),
            (17, "/export 12", words("Save task 12's thread as Markdown", "/export alone saves every message.")),
        ],
    ),
    (
        "Members",
        "Manage members, their models and their conversations.",
        &[
            (2, "/model @name M", words("Switch a member's model", "/model @name lists its choices.")),
            (
                21,
                "/effort @name L",
                words("Set how hard a member thinks", "low, medium, high, xhigh, max, default or auto. auto: its task's effort, else the model's default."),
            ),
            (40, "/fast @name", words("Turn a member's fast mode on or off", "The same model, faster, at a higher price. Claude Code or OpenAI.")),
            (41, "/ultrafast @name", words("Turn a member's ultrafast mode on or off", "Faster than fast, at a higher price. OpenAI only.")),
            (22, "/role @name R", words("Set a member's role", "Writer, reviewer, advisor or none. Members window: r.")),
            (9, "/context @name", words("Show context use", "Antigravity has no category breakdown.")),
            (19, "/compact @name", words("Compact context after a member's turn", "@all: everyone")),
            (20, "/rewind @name", words("Go back to before a message", "Take a member's conversation back without changing its files.")),
            (31, "/clear", words("Drop tasks, clear contexts and stream", "Drops open, claimed and scheduled tasks. @ann: context only.")),
            (23, "/btw @name Q", words("Ask a member aside, even mid-turn", "The group does not see it.")),
            (4, "/stop @name", words("Stop a member's turn", "@all: everyone. $: your own running $ commands.")),
            (
                24,
                "/spawn name",
                words(
                    "Add a member while the group runs",
                    "A model after the name starts it on that model. --resume goes on with a copy of a Claude Code session.",
                ),
            ),
            (26, "/kill @name", words("Stop and remove a member", "Its claimed tasks reopen.")),
            (27, "/rename …", words("Rename a member or the session", "/rename - clears the session name.")),
            (3, "/login [platform]", words("Show sign-in help", "Antigravity, Claude Code or OpenAI.")),
            (25, "/logout openai", words("Sign out or remove the OpenAI API key", "Choose whether to sign out of ChatGPT or remove the saved key.")),
        ],
    ),
    (
        "Tasks",
        "Assign work, review it and make decisions.",
        &[
            (10, "/task title", words("Add a task now or schedule it", "/task at 18:00 @bob title")),
            (42, "/quick text", words("Give a small task to a writer", "The task waits if the writer is busy.")),
            (11, "/assign 4 @bob", words("Give task 4 to bob and wake him", "")),
            (
                36,
                "/task-edit 4 [title]",
                words(
                    "Edit a task's title or acceptance criteria",
                    "Use Alt+Enter or Ctrl+J for a new line. Put -- on its own line, then one criterion per line.",
                ),
            ),
            (37, "/task-drop 4 reason", words("Drop one task", "Give the reason on one line.")),
            (38, "/task-reopen 4 handoff", words("Return one task to the open list", "Say what the next owner needs to know.")),
            (39, "/task-wait 4", words("Release a task wait", "Add 7 to wait for task 7. Add reply 17 to hold after the reply to #17.")),
            (14, "/review 3 ok [note]", words("Approve a task or plan, or send it back", "Use back with a reason to send it back.")),
            (15, "/plan-delegate 3 [revoke]", words("Delegate plan approval for task 3", "Includes its parts. revoke takes back approval.")),
            (12, "/poll q | a | b", words("Ask everyone to vote", "Votes stay hidden until all members vote. /poll close 3 ends it.")),
            (13, "/vote 3 a why", words("Vote, then say why", "Use an option number or text. /vote alone reopens polls put off.")),
            (16, "/keep 12", words("Keep message 12 as a standing decision", "Run again to stop keeping it.")),
            (18, "/merge @name", words("Fast-forward main to the ready commit", "The member rebases before the merge.")),
            (7, "/check", words("Show the project's check command", "Opens its setup card if needed.")),
        ],
    ),
    (
        "Session",
        "Pause, restart or close Collab.",
        &[
            (28, "/restart", words("Restart Collab without losing conversations", "Rebuilds Collab in its own project first.")),
            (29, "/pause", words("Hold new posts and wakes", "Turns finish. /resume or restart ends the pause.")),
            (30, "/resume", words("End /pause", "Send what waited to the members.")),
            (8, "/quit", words("Quit without asking and stop every member", "Ctrl+D asks first.")),
        ],
    ),
];

const COMMAND_COUNT: usize = {
    let (mut count, mut i) = (0, 0);
    while i < COMMAND_GROUPS.len() {
        count += COMMAND_GROUPS[i].2.len();
        i += 1;
    }
    count
};

pub(super) const COMMANDS: &[(&str, &str)] = &{
    let mut picker = [("", ""); COMMAND_COUNT];
    let mut group = 0;
    while group < COMMAND_GROUPS.len() {
        let entries = COMMAND_GROUPS[group].2;
        let mut row = 0;
        while row < entries.len() {
            let (position, usage, text) = entries[row];
            assert!(picker[position].0.is_empty());
            picker[position] = (usage, text.short);
            row += 1;
        }
        group += 1;
    }
    picker
};

pub(crate) fn help_commands() -> impl Iterator<Item = (&'static str, impl Iterator<Item = (&'static str, Words)>)> {
    COMMAND_GROUPS.iter().map(|&(heading, _, entries)| (heading, entries.iter().map(|&(_, usage, text)| (usage, text))))
}
