use super::{LISTED, files, whole};
use dvn_core::{
    Branch, Head, Paint, Tag, Tone,
    json::{self, Object},
};
use std::fmt::Write;

// ---- Tags ----

fn tag_line(tag: &Tag) -> Object {
    let mut line = Object::new("tag");
    line.text("name", &tag.name)
        .text("commit", &tag.commit)
        .text("time", &tag.time)
        .text("message", &tag.message);
    line
}
pub fn tags(all: &[Tag], paint: Paint) -> String {
    if all.is_empty() {
        let command = paint.strong("dvn tag NAME");
        return format!("no tags yet. To name the latest commit: {command}\n");
    }
    let width = all.iter().map(|tag| tag.name.len()).max().unwrap_or(0);
    let mut out = String::new();
    for tag in all {
        let first = dvn_core::visible(tag.message.lines().next().unwrap_or_default());
        let line = format!(
            "{}  {}  {}  {first}",
            paint.strong(&format!("{:width$}", tag.name)),
            paint.id(&tag.commit),
            paint.soft(&tag.time)
        );
        let _ = writeln!(out, "{}", line.trim_end());
    }
    out
}
pub fn tags_json(all: &[Tag]) -> String {
    let mut out = String::new();
    for tag in all {
        let _ = writeln!(out, "{}", tag_line(tag).line());
    }
    let mut end = json::end();
    end.number("tags", all.len() as u64);
    whole(out, &end)
}

/// What was done to one tag.
pub fn tagged(tag: &Tag, there: bool, paint: Paint) -> String {
    let (id, name) = (paint.id(&tag.commit), paint.strong(&tag.name));
    match there {
        true => format!("{} {id} as {name}\n", paint.head(Tone::Good, "tagged")),
        false => format!("{} the tag {name} of {id}\n", paint.strong("deleted")),
    }
}
pub fn tagged_json(tag: &Tag, there: bool) -> String {
    let mut end = json::end();
    end.flag("deleted", !there);
    whole(tag_line(tag).line() + "\n", &end)
}
// ---- Branches ----

fn branch_line(branch: &Branch) -> Object {
    let mut line = Object::new("branch");
    line.text("name", &branch.name);
    match branch.commit.is_empty() {
        true => line.raw("commit", "null"),
        false => line
            .text("commit", &branch.commit)
            .text("time", &branch.time)
            .text("message", &branch.message),
    };
    line.flag("current", branch.current);
    line
}

/// The first line of `status -sb`, as Git writes it.
pub fn status_branch(status: &dvn_core::Status) -> String {
    let Some(head) = &status.head else {
        return String::new();
    };
    let mut line = match (&head.branch, &head.commit) {
        (Some(branch), Some(_)) => format!("## {branch}"),
        (Some(branch), None) => format!("## No commits yet on {branch}"),
        (None, _) => "## HEAD (no branch)".to_string(),
    };
    if let Some(up) = &status.upstream {
        line += &format!("...{}", up.name);
        match (up.ahead, up.behind) {
            (0, 0) => {}
            (ahead, 0) => line += &format!(" [ahead {ahead}]"),
            (0, behind) => line += &format!(" [behind {behind}]"),
            (ahead, behind) => line += &format!(" [ahead {ahead}, behind {behind}]"),
        }
    }
    line + "\n"
}
pub fn branches(all: &[Branch], head: &Head, paint: Paint) -> String {
    let mut out = String::new();
    match (&head.branch, &head.commit) {
        (None, Some(id)) => {
            let _ = writeln!(out, "* {} at {}", paint.strong("no branch"), paint.id(id));
        }
        (Some(name), None) => {
            let _ = writeln!(out, "* {}  no commits yet", paint.strong(name));
        }
        _ => {}
    }
    let width = all
        .iter()
        .map(|branch| branch.name.len())
        .max()
        .unwrap_or(0);
    for branch in all {
        let first = dvn_core::visible(branch.message.lines().next().unwrap_or_default());
        let mark = if branch.current { '*' } else { ' ' };
        let line = format!(
            "{mark} {}  {}  {}  {first}",
            paint.strong(&format!("{:width$}", branch.name)),
            paint.id(&branch.commit),
            paint.soft(&branch.time)
        );
        let _ = writeln!(out, "{}", line.trim_end());
    }
    out
}
pub fn branches_json(all: &[Branch], head: &Head) -> String {
    let mut out = String::new();
    for branch in all {
        let _ = writeln!(out, "{}", branch_line(branch).line());
    }
    let mut end = json::end();
    end.number("branches", all.len() as u64);
    match &head.branch {
        Some(name) => end.text("head", name),
        None => end.raw("head", "null"),
    };
    match &head.commit {
        Some(id) => end.text("commit", id),
        None => end.raw("commit", "null"),
    };
    whole(out, &end)
}

/// What was done to one branch: `created`, `deleted` or `renamed`.
/// What `rm` did without a lock.
pub fn removed(done: &dvn_core::Tracked, cached: bool, paint: Paint) -> String {
    if cached {
        return done.painted(false, paint);
    }
    let count = done.changed.len() as u64;
    let mut out = format!("{} {}\n", paint.strong("deleted"), files(count));
    for path in done.changed.iter().take(LISTED as usize) {
        let _ = writeln!(out, "  {path}");
    }
    if count > LISTED {
        let line = format!("and {} more", files(count - LISTED));
        let _ = writeln!(out, "  {}", paint.soft(&line));
    }
    out
}
pub fn branched(branch: &Branch, done: &str, paint: Paint) -> String {
    let name = paint.strong(&branch.name);
    let at = match branch.commit.is_empty() {
        true => String::new(),
        false => format!(" at {}", paint.id(&branch.commit)),
    };
    match done {
        "created" => format!("{} the branch {name}{at}\n", paint.head(Tone::Good, "made")),
        "deleted" => format!(
            "{} the branch {name}, which was{at}\n",
            paint.strong("deleted")
        ),
        _ => format!(
            "{} the branch to {name}\n",
            paint.head(Tone::Good, "renamed")
        ),
    }
}
pub fn branched_json(branch: &Branch, done: &str) -> String {
    let mut end = json::end();
    end.text("done", done);
    whole(branch_line(branch).line() + "\n", &end)
}
