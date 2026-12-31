use super::*;
use crate::store::{Receipt, ReceiptKind, ReceiptResult};

/// Render only for a review carried by this read. The card and stored notice
/// keep the full delivery. Return true when we supplied a delta, not a diff.
pub(super) fn write(hub: &Hub, name: &str, id: i64, cmd: &str, news_start: usize, out: &mut String) -> stoolap::Result<bool> {
    let sha = hub.done_at(id);
    let (accept, repro, rows, base, notice, pr) = hub.read(|s| {
        let accept = s.accept(id)?;
        let repro = s.review_accept(id, &accept)?;
        let rows = s.receipt(id)?;
        let pr = s.pr(id)?.map(|n| Ok::<_, stoolap::Error>((n, s.pr_delivery(id)?))).transpose()?;
        let base = if pr.as_ref().is_none_or(|(_, target)| target.is_none()) && s.sent_back_by(id)?.is_some_and(|back| back.by == name) {
            s.review_base(id, name)?
                // A review of a result without a commit did not review any code.
                .filter(|base| base.sha.is_some() || sha.is_none())
                .map(|base| Ok::<_, stoolap::Error>((s.receipt_at(id, Some(base.delivery))?, base)))
                .transpose()?
        } else {
            None
        };
        stoolap::Result::Ok((accept, repro, rows, base, s.done_notice(id)?, pr))
    })?;
    let show_pr = |out: &mut String| {
        if let Some((n, target)) = pr {
            if let Some(t) = target {
                let _ = writeln!(out, "\nPR #{n} targets {:?}: {}. Run `git diff {}`.", t.branch, t.stat, t.range());
            } else {
                let _ = writeln!(out, "\nPR #{n} has no recorded target. This delivery uses the previous review basis.");
            }
        }
    };
    if rows.is_empty() && accept.is_empty() {
        show_pr(out);
        return Ok(false);
    }
    let second = base.is_some();
    if let Some((body, _)) = notice.filter(|(_, reviewer)| reviewer.as_deref() == Some(name))
        && let Some((at, _)) = out[news_start..].match_indices(&body).find(|(at, _)| {
            let prefix = out[news_start..news_start + at].lines().next_back().unwrap_or_default();
            prefix.starts_with('#') && prefix.ends_with(" collab [done] ")
        })
    {
        let at = news_start + at;
        let route = format!("; @{name} reviews it");
        if let Some((header, suffix)) = body.rsplit_once(&route) {
            let end = suffix.lines().next().unwrap_or_default();
            let mut short =
                if second && base.as_ref().is_some_and(|(_, base)| base.sha != sha) { format!("{header}{route}.") } else { format!("{header}{route}{end}") };
            for line in suffix.lines().skip(1).filter(|line| !line.starts_with("- accept: ")) {
                let _ = write!(short, "\n{line}");
            }
            out.replace_range(at..at + body.len(), &short);
        }
    }
    fn short(sha: &str) -> &str {
        sha.get(..7).unwrap_or(sha)
    }
    let _ = write!(out, "\nReceipt of task {id}");
    if let Some(sha) = sha.as_deref() {
        let _ = write!(out, " at {}", short(sha));
    }
    if let Some((_, base)) = &base {
        if let Some(before) = base.sha.as_deref() {
            let _ = write!(out, " (changes since {})", short(before));
        } else {
            out.push_str(" (changes since your review)");
        }
    }
    out.push_str(":\n");
    if let Some((_, base)) = &base
        && let Some(after) = sha.as_deref().filter(|after| Some(*after) != base.sha.as_deref())
    {
        if base.next_sha.as_deref() == Some(after)
            && let (Some(command), Some(paths)) = (&base.next_command, &base.next_paths)
        {
            let _ = writeln!(out, "- Run `{command}`.");
            out.push_str(paths);
        } else if !cmd.is_empty() {
            let _ = writeln!(out, "- Run `{cmd}`.");
        } else if let Some(before) = &base.sha {
            let _ = writeln!(out, "- Run `git diff {before}..{after}`.");
        }
    }
    let baseline = base.as_ref().map(|(rows, base)| (base.criteria.as_str(), rows.as_slice()));
    render(out, id, &accept, &repro, &rows, baseline, |out, shot| {
        if let Some(data) = hub.review_data.get() {
            shot_preview(out, hub, data, id, shot);
        }
    });
    show_pr(out);
    Ok(second)
}

fn render(
    out: &mut String,
    task: i64,
    accept: &str,
    repro: &str,
    rows: &[Receipt],
    before: Option<(&str, &[Receipt])>,
    mut preview: impl FnMut(&mut String, &Receipt),
) {
    let criteria: Vec<_> = store::task_criteria(accept).collect();
    let old = before.map_or("", |(criteria, _)| criteria);
    let mut unchanged = 0;
    let previous_rows = before.map_or(&[][..], |(_, rows)| rows);
    let mut matched = vec![false; previous_rows.len()];
    let mut show = |row: &Receipt| {
        let same = previous_rows.iter().enumerate().position(|(i, p)| {
            !matched[i]
                && p.old.is_none()
                && p.kind == row.kind
                && p.what == row.what
                && p.criterion == row.criterion
                && p.place == row.place
                && p.runner == row.runner
        });
        if let Some(i) = same {
            matched[i] = true;
            if previous_rows[i].result == row.result
                && matches!(row.result, ReceiptResult::Pass | ReceiptResult::Given)
                && (row.kind != ReceiptKind::Shot || row.reason.is_some())
                && !row.criterion.as_deref().is_some_and(|c| repro.lines().any(|r| r == c))
            {
                unchanged += 1;
                return false;
            }
        }
        true
    };
    let mut row_line = |out: &mut String, row: &Receipt, matched: bool| {
        let line = row.line();
        if matched && row.kind == ReceiptKind::Command {
            let _ = write!(out, "  {}", line.head);
            if let Some(reason) = &row.reason {
                let _ = write!(out, " ({})", reason.lines().next().unwrap_or_default());
            }
            if row.place == Some("worktree") {
                out.push_str(" (member's worktree)");
            }
            out.push('\n');
        } else {
            let _ = writeln!(out, "{}{}: {}", if matched { "  " } else { "- " }, line.head, line.what);
        }
        if row.kind == ReceiptKind::Shot {
            preview(out, row);
        }
    };
    for criterion in &criteria {
        let mut heading = before.is_none() || !store::task_criteria(old).any(|c| c == *criterion);
        if heading {
            let _ = writeln!(out, "- {criterion}");
        }
        for row in rows.iter().filter(|r| r.old.is_none() && r.criterion.as_deref() == Some(*criterion)) {
            if show(row) {
                if !heading {
                    let _ = writeln!(out, "- {criterion}");
                    heading = true;
                }
                row_line(out, row, true);
            }
        }
    }
    for removed in store::task_criteria(old).filter(|c| !criteria.contains(c)) {
        let _ = writeln!(out, "- Removed: {removed}");
    }
    for (has_criterion, title) in [(true, "Path evidence:"), (false, "Other evidence:")] {
        let mut heading = false;
        for row in rows
            .iter()
            .filter(|r| r.old.is_none() && r.criterion.as_deref().is_some() == has_criterion && !r.criterion.as_deref().is_some_and(|c| criteria.contains(&c)))
        {
            if show(row) {
                if !heading {
                    let _ = writeln!(out, "{title}");
                    heading = true;
                }
                row_line(out, row, false);
            }
        }
    }
    for (row, _) in previous_rows.iter().zip(matched).filter(|(r, matched)| r.old.is_none() && !matched) {
        let _ = writeln!(out, "- Removed evidence: {}", row.line().what);
    }
    if unchanged != 0 {
        let _ = writeln!(out, "Unchanged evidence: {unchanged} pass or given.");
    }
    let old = rows.iter().filter(|r| r.old.is_some()).count();
    if old != 0 {
        let _ = writeln!(out, "Old rows omitted: {old}. Query receipts with task = {task}.");
    }
}

fn shot_preview(out: &mut String, hub: &Hub, data: &Path, task: i64, row: &Receipt) {
    use crate::runtime::media::shots::{delivery_preview_path, needs_delivery_preview};
    let source = row.reason.as_deref().and_then(|r| r.strip_prefix("from task ")).and_then(|id| id.parse().ok()).unwrap_or(task);
    let Ok(Some(path)) = hub.read(|s| s.review_shot(source)) else { return };
    let path = Path::new(&path);
    if path.parent() != Some(data.join("shots").as_path()) || !path.file_name().is_some_and(|n| n.to_string_lossy().starts_with(&format!("task-{source}-"))) {
        return;
    }
    let preview = delivery_preview_path(path);
    if preview.is_file() {
        let _ = writeln!(out, "  Preview: {}", preview.display());
    } else if !matches!(needs_delivery_preview(path), Ok(false)) {
        let _ = writeln!(out, "  Preview unavailable. Open the original: {}", path.display());
    }
}

#[test]
fn a_review_wake_names_its_saved_pr_target_and_warns_for_an_old_delivery() {
    let db = stoolap::Database::open_in_memory().unwrap();
    store::init_schema(&db).unwrap();
    let hub = Hub::new(Session::new(db).unwrap()).unwrap();
    let pr = store::PrDelivery { branch: "next".into(), base: "a".repeat(40), head: "b".repeat(40), stat: "1 file changed".into() };
    for (id, target) in [(1, Some(&pr)), (2, None)] {
        hub.write(|s| {
            let mut title = String::new();
            s.add_task(id, "work", "ann", None, None)?;
            s.claim(id, "ann", &mut title)?;
            let receipt = store::ReceiptRows { sha: Some(&pr.head), tree: None, rows: &[] };
            s.done_delivery(id, "ann", None, Some("ben"), false, Some(&pr.head), Some((None, &receipt)), Some(7), target, false, false, &mut title)
        })
        .unwrap();
        let mut text = String::new();
        write(&hub, "ben", id, "", 0, &mut text).unwrap();
        let want = if target.is_some() {
            format!("PR #7 targets \"next\": 1 file changed. Run `git diff {}`.", pr.range())
        } else {
            "PR #7 has no recorded target.".into()
        };
        assert!(text.contains(&want), "{text}");
    }
}

#[test]
fn a_review_delta_keeps_repro_failures_and_path_rules_but_not_old_runs() {
    let commands = "$ first\n$ repro\n$ failure\n$ removed";
    let row = |what: &str, result| Receipt { result, ..Receipt::waiting(ReceiptKind::Command, what, Some(format!("$ {what}"))) };
    let mut prior = vec![row("first", ReceiptResult::Pass), row("repro", ReceiptResult::Pass), row("failure", ReceiptResult::Fail)];
    let mut now = prior.clone();
    prior.push(row("removed", ReceiptResult::Pass));
    now.push(Receipt { old: Some("012345678".into()), ..row("old run", ReceiptResult::Pass) });
    let rule = Receipt { result: ReceiptResult::NotRun, ..Receipt::waiting(ReceiptKind::Command, "check-page", Some("web/**: $ check-page".into())) };
    now.push(rule.clone());
    prior.push(rule);
    let mut text = String::new();
    render(&mut text, 42, "$ first\n$ repro\n$ failure", "$ repro", &now, Some((commands, &prior)), |_, _| {});
    assert!(!text.contains("$ first") && !text.contains("$ old run"), "{text}");
    assert!(text.contains("- $ repro\n  pass\n") && text.contains("- $ failure\n  fail\n"), "{text}");
    assert!(text.contains("- Removed: $ removed\n") && text.contains("- Removed evidence: $ removed\n"), "{text}");
    assert!(text.contains("Path evidence:\n- not run: $ check-page\n"), "{text}");
    assert!(text.contains("Old rows omitted: 1. Query receipts with task = 42."), "{text}");
}
