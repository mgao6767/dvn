//! The list of an interactive rebase, as Git writes it, and the editor that changes it.
use dvn_core::{EDIT, Error, FIXUP, PICK, Result, SQUASH};
use std::{fs, io::Write, path::Path, process::Command};

const HELP: &str = "
# Commands:
# p, pick COMMIT = use the commit
# r, reword COMMIT = use the commit, and wait after it for another message
# e, edit COMMIT = use the commit, and wait after it for changes
# s, squash COMMIT = use the commit, as one commit with the one before, with both messages
# f, fixup COMMIT = like squash, with the message of the one before only
# d, drop COMMIT = leave the commit out
#
# The lines are done from the top down, and can be put in another order.
# A line that is taken out is a commit that is left out.
# With every line taken out, nothing is done.
#
# Where the rebase waits: dvn commit --amend -m \"...\", then dvn rebase --continue
";

/// The list as it is given to the editor: the oldest commit first.
pub fn text(commits: &[(String, String)]) -> String {
    let mut out = String::new();
    for (id, subject) in commits {
        out += &format!("pick {} {subject}\n", &id[..id.len().min(12)])
    }
    out + HELP
}
/// What a list says: each commit that is used, with what is done with it.
pub fn read(text: &str) -> Result<Vec<(u8, String)>> {
    let mut steps = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut words = line.split_whitespace();
        let (word, commit) = (words.next().unwrap_or_default(), words.next());
        let step = match word {
            "p" | "pick" => Some(PICK),
            "r" | "reword" | "e" | "edit" => Some(EDIT),
            "s" | "squash" => Some(SQUASH),
            "f" | "fixup" => Some(FIXUP),
            "d" | "drop" => None,
            _ => {
                return Err(Error::invalid(format!(
                    "{word} is no command of a rebase, in the line: {line}"
                ))
                .next("the commands", "pick, reword, edit, squash, fixup, drop"));
            }
        };
        let Some(commit) = commit else {
            return Err(Error::invalid(format!("the line names no commit: {line}")));
        };
        if let Some(step) = step {
            steps.push((step, commit.to_string()))
        }
    }
    Ok(steps)
}
/// The editor, as Git chooses it for this list.
fn editor() -> Result<Vec<String>> {
    let names = ["GIT_SEQUENCE_EDITOR", "GIT_EDITOR", "VISUAL", "EDITOR"];
    let set = names.iter().find_map(|name| {
        let value = std::env::var(name).ok()?;
        (!value.trim().is_empty()).then_some(value)
    });
    let line = set.unwrap_or_else(|| match cfg!(windows) {
        true => "notepad".to_string(),
        false => "vi".to_string(),
    });
    // As Git reads it: words as a shell splits them. A path of a program is one word.
    if Path::new(&line).is_file() {
        return Ok(vec![line]);
    }
    let words = shlex::split(&line).filter(|words| !words.is_empty());
    words.ok_or_else(|| Error::invalid(format!("the editor {line:?} is no command")))
}
/// Let the person change the list in their editor, and read what they made of it.
///
/// With `apart`, what the editor prints goes where messages go, so that the answer of
/// dvn stays all that is on the standard output.
pub fn edit(commits: &[(String, String)], apart: bool) -> Result<Vec<(u8, String)>> {
    let words = editor()?;
    let mut list = tempfile::Builder::new()
        .prefix("dvn-rebase-todo-")
        .suffix(".txt")
        .tempfile()?;
    list.write_all(text(commits).as_bytes())?;
    // Close the file for editors that replace it. The path is still
    // ours to remove when the editor returns or fails to start.
    let path = list.into_temp_path();
    let mut command = Command::new(&words[0]);
    command.args(&words[1..]).arg(&path);
    if apart {
        command.stdout(std::io::stderr());
    }
    match command.status() {
        Ok(status) if status.success() => read(&fs::read_to_string(&path)?),
        Ok(_) => Err(Error::invalid(format!(
            "the editor {} did not end well, so nothing was done",
            words[0]
        ))),
        Err(e) => Err(
            Error::invalid(format!("the editor {} did not start: {e}", words[0])).next(
                "name another one",
                "set EDITOR, or GIT_SEQUENCE_EDITOR as for Git",
            ),
        ),
    }
}
