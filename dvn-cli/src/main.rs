mod answer;
mod command;
mod git;
mod synced;
mod todo;

use anstream::AutoStream;
use clap::{Args, ColorChoice, CommandFactory, Parser, ValueEnum, error::ErrorKind};
use command::Command;
use dvn_core::{DiffOptions, Drive, Error, Limits, Paint, Result};
use std::{
    env,
    io::{self, BufWriter, Write},
    path::Path,
};

const EXAMPLES: &str = "\
Examples:
  dvn show loans.dta                       columns and first rows of a table
  dvn init && dvn add . && dvn commit -m \"first version\"
  dvn diff --limit 0                       how much changed since the last commit
  dvn diff --changes 101:200               part of a long list of changes
  dvn diff HEAD~1 HEAD --json              every change, for a program";
const NOTES: &str = "\
Every command answers on stdout and says what it left out. With --json it writes one object
to a line and ends with one of the type \"end\". Errors go to stderr with a name in brackets
and what can be done. Exit codes: 0 done, 1 differences (diff --exit-code), 2 wrong usage,
3 conflict, 4 damaged data, 5 input, output or unsupported.

A revision is HEAD, a branch, REMOTE/BRANCH, a tag, or the first 8 or more digits of a commit
ID. ~N after it goes N commits back, and ^2 to the second parent of a merge. HEAD@{N} and
BRANCH@{N} are where it was N moves ago, and stash@{N} is an entry of the stash. After
\"dvn git on\", git:REV is the data that belongs to a commit of Git, such as git:main. data:ID
is the newest commit with the data that \"dvn log\" shows this ID for, by its first 8 or more
digits.
Only file bytes and relative UTF-8 paths are versioned. Filesystem metadata, ACLs,
timestamps, alternate streams, hard-link topology, sparse layout and xattrs are excluded.
Close programs that write to tracked files before commit or checkout.
Deleted bytes remain in history. Keep a separate backup for device loss.";

/// Version control for large data files, with the commands of Git
#[derive(Parser)]
#[command(name = "dvn", bin_name = "dvn", version, max_term_width = 100)]
#[command(before_long_help = EXAMPLES, after_long_help = NOTES)]
struct Cli {
    /// One object of JSON to a line, for programs. The last one has the type "end"
    #[arg(long, global = true)]
    json: bool,
    /// When to colour text. A pipe and NO_COLOR turn auto off
    #[arg(
        long,
        global = true,
        value_enum,
        default_value = "auto",
        value_name = "WHEN"
    )]
    color: ColorChoice,
    #[command(flatten)]
    limits: LimitArgs,
    #[command(subcommand)]
    command: Command,
}
// What every command that opens a repository takes. The variables DVN_THREADS, DVN_MEMORY
// and DVN_DRIVE set the same things, and options win over them.
#[derive(Args)]
struct LimitArgs {
    /// Worker threads, 1 to 256 [default: one per processor] [env: DVN_THREADS]
    #[arg(long, global = true, value_name = "N", help_heading = "Limits")]
    threads: Option<usize>,
    /// Memory budget, e.g. 2GiB [default: half of RAM] [env: DVN_MEMORY]
    #[arg(long, global = true, value_name = "SIZE", value_parser = mebibytes)]
    #[arg(help_heading = "Limits")]
    memory: Option<usize>,
    /// What kind of drive holds the repository [default: auto] [env: DVN_DRIVE]
    #[arg(
        long,
        global = true,
        value_enum,
        value_name = "KIND",
        help_heading = "Limits"
    )]
    drive: Option<DriveKind>,
}
#[derive(Clone, Copy, ValueEnum)]
enum DriveKind {
    Auto,
    Ssd,
    Hdd,
}

/// Whether text is coloured from here on, which `auto` leaves to where it goes.
fn colour(choice: ColorChoice) {
    match choice {
        ColorChoice::Auto => anstream::ColorChoice::Auto,
        ColorChoice::Always => anstream::ColorChoice::Always,
        ColorChoice::Never => anstream::ColorChoice::Never,
    }
    .write_global()
}
/// Write lines for a person to stderr.
fn tell(text: impl FnOnce(Paint) -> String) {
    match AutoStream::choice(&io::stderr()) {
        anstream::ColorChoice::Never => eprint!("{}", text(Paint(false))),
        _ => anstream::eprint!("{}", text(Paint(true))),
    }
}
/// Write an answer to stdout. Without `paint` it is never coloured.
fn answer<R>(
    choice: anstream::ColorChoice,
    paint: bool,
    write: impl FnOnce(bool, &mut dyn Write) -> Result<R>,
) -> Result<R> {
    let painted = AutoStream::new(io::stdout(), choice);
    let color = paint && painted.current_choice() != anstream::ColorChoice::Never;
    // Without colour nothing stands between dvn and the output.
    let mut out: BufWriter<Box<dyn Write>> = BufWriter::with_capacity(
        64 << 10,
        match color {
            true => Box::new(painted.lock()),
            false => Box::new(io::stdout().lock()),
        },
    );
    let done = write(color, &mut out);
    // What was found before an error is part of the answer.
    let flushed = out.flush();
    let done = done?;
    flushed?;
    Ok(done)
}

/// The limits from the options, or else from the environment.
fn limits(args: &LimitArgs) -> Result<Limits> {
    let var = |name: &'static str| match env::var(name) {
        Ok(text) if !text.is_empty() => Ok(Some((name, text))),
        Err(env::VarError::NotUnicode(_)) => Err(Error::invalid(format!("{name} is not Unicode"))),
        _ => Ok(None),
    };
    let (threads, memory, drive) = (var("DVN_THREADS")?, var("DVN_MEMORY")?, var("DVN_DRIVE")?);
    let wrong = |(name, text): &(&str, String)| Error::invalid(format!("bad {name}: {text}"));
    let threads = match (args.threads, threads) {
        (Some(n), _) => Some(n),
        (None, Some(set)) => Some(set.1.parse().map_err(|_| wrong(&set))?),
        (None, None) => None,
    };
    let memory = match (args.memory, memory) {
        (Some(mib), _) => Some(mib),
        (None, Some(set)) => Some(mebibytes(&set.1).map_err(|_| wrong(&set))?),
        (None, None) => None,
    };
    let drive = match (args.drive, drive) {
        (Some(kind), _) => Some(kind),
        (None, Some(set)) => Some(DriveKind::from_str(&set.1, false).map_err(|_| wrong(&set))?),
        (None, None) => None,
    };
    let mut limits = threads.map_or_else(Limits::default, Limits::with_threads);
    if let Some(mib) = memory {
        limits.memory_mib = mib
    }
    if let Some(kind) = drive {
        limits.drive = match kind {
            DriveKind::Auto => Drive::Auto,
            DriveKind::Ssd => Drive::Ssd,
            DriveKind::Hdd => Drive::Hdd,
        }
    }
    Ok(limits)
}
fn mebibytes(text: &str) -> std::result::Result<usize, String> {
    let (number, unit) = match text.strip_suffix("GiB") {
        Some(number) => (number, 1024),
        None => (text.strip_suffix("MiB").unwrap_or(text), 1),
    };
    let number = number.trim().parse::<usize>().ok();
    number
        .and_then(|n| n.checked_mul(unit))
        .ok_or_else(|| "a number of MiB, or a number followed by MiB or GiB".into())
}
/// How many characters a line of the output has room for.
fn terminal() -> usize {
    match terminal_size::terminal_size_of(io::stdout()) {
        Some((width, _)) => width.0.into(),
        None => DiffOptions::default().width,
    }
}

/// Say how a problem in the options ends: help and the version are answers, and all else is
/// an error.
fn parse(json: bool) -> std::result::Result<Cli, i32> {
    Cli::try_parse().map_err(|e| {
        let answer = matches!(e.kind(), ErrorKind::DisplayHelp | ErrorKind::DisplayVersion);
        if answer {
            let _ = e.print();
        } else {
            let text = e.render().to_string();
            let text = text.trim_start_matches("error: ").trim_end();
            report(&late(Error::invalid(text)), json)
        }
        e.exit_code()
    })
}

/// The error, or a clearer one if its cause is an option after `--`, where every word is
/// a name.
fn late(mut e: Error) -> Error {
    let args: Option<Vec<String>> = env::args_os()
        .skip(1)
        .map(|a| a.into_string().ok())
        .collect();
    let args = args.unwrap_or_default();
    let Some(at) = args.iter().position(|arg| arg == "--") else {
        return e;
    };
    if !["usage", "unknown-path", "file-not-found"].contains(&e.name) {
        return e;
    }
    let (before, after) = (&args[..at], &args[at + 1..]);
    let mut root = Cli::command();
    root.build();
    let Some(command) = before.iter().find_map(|arg| root.find_subcommand(arg)) else {
        return e;
    };
    // How many words an option takes with it, if this is one.
    let option = |word: &str| {
        let (name, value) = match word.split_once('=') {
            Some((name, _)) => (name, true),
            None => (word, false),
        };
        let arg = command.get_arguments().find(|arg| {
            let short = arg.get_short().map(|c| format!("-{c}"));
            let long = arg.get_long().map(|long| format!("--{long}"));
            let old = arg.get_all_aliases().unwrap_or_default();
            let old = old.iter().any(|old| name.strip_prefix("--") == Some(old));
            short.as_deref() == Some(name) || long.as_deref() == Some(name) || old
        })?;
        let values = arg.get_num_args().map_or(1, |n| n.max_values());
        let more = arg.get_action().takes_values() && !value;
        Some(if more { values } else { 0 })
    };
    // A file may have such a name. Then the error is about something else.
    let meant = after.iter().find(|word| {
        option(word).is_some()
            && match &e.path {
                Some(path) => path.rsplit(['/', '\\']).next() == Some(word),
                None => !Path::new(word).exists(),
            }
    });
    let Some(meant) = meant else { return e };
    e.message = format!("{meant} comes after --, so it was not read as an option");
    e.next.clear();
    let (mut options, mut names) = (Vec::new(), Vec::new());
    let mut words = after.iter();
    while let Some(word) = words.next() {
        match option(word) {
            Some(values) => {
                options.push(word);
                options.extend(words.by_ref().take(values))
            }
            None => names.push(word),
        }
    }
    // Without a name, the command would be about every file.
    let all = || before.iter().chain(options.iter().copied());
    if names.is_empty() || args.iter().any(|arg| arg.contains(char::is_control)) {
        return e;
    }
    let purpose = match all().any(|arg| arg == "--force") {
        true => "destroy changes, with options before --",
        false => "put options before --",
    };
    let words: Vec<String> = all().map(|arg| dvn_core::word(arg)).collect();
    let names: Vec<String> = names.into_iter().map(|arg| dvn_core::word(arg)).collect();
    e.next(
        purpose,
        format!("dvn {} -- {}", words.join(" "), names.join(" ")),
    )
}
fn report(e: &Error, json: bool) {
    match json {
        true => eprintln!("{}", e.json()),
        false => tell(|paint| e.painted(paint)),
    }
}
/// Where the repository is, if not here. Paths in errors start there.
fn root(cwd: &Path) -> Option<&Path> {
    let mut above = cwd.ancestors();
    let root = above.find(|dir| dir.join(".dvn").is_dir())?;
    (root != cwd).then_some(root)
}
fn main() {
    // The same room for the work on every system: the first thread of a program has
    // 1 MiB on Windows and 8 MiB elsewhere.
    let work = std::thread::Builder::new().stack_size(16 << 20).spawn(work);
    match work.map(|work| work.join()) {
        Ok(Ok(())) => {}
        // A panic has said what it is.
        Ok(Err(_)) => std::process::exit(101),
        Err(e) => {
            eprintln!("error: no thread could be started: {e}");
            std::process::exit(5)
        }
    }
}
fn work() {
    if env::args_os().len() < 2 {
        let _ = Cli::command().print_long_help();
        return;
    }
    // The parser may fail before it knows, and then the error has to be JSON as well.
    let before = env::args_os().take_while(|arg| arg != "--");
    let before: Vec<_> = before.collect();
    let json = before.iter().any(|arg| arg == "--json");
    let never = |two: &[std::ffi::OsString]| two[0] == "--color" && two[1] == "never";
    if before.iter().any(|arg| arg == "--color=never") || before.windows(2).any(never) {
        colour(ColorChoice::Never)
    }
    let run = |cli: Cli| {
        let cwd = env::current_dir()?;
        let here = cli.command.local_files(&cwd);
        limits(&cli.limits)
            .and_then(|limits| cli.command.execute(&cwd, limits, cli.json))
            .map_err(|mut e| {
                if e.name == "bad-lock"
                    && let Some(top) = cwd.ancestors().find(|dir| dir.join(".dvn").is_dir())
                {
                    git::way_out(top, &mut e)
                }
                if !here
                    && let Some(root) = root(&cwd)
                    && e.next.iter().any(|(_, command)| command.contains(" -- "))
                {
                    let root = dvn_core::word(&root.display().to_string());
                    e.next.insert(0, ("first go to", format!("cd {root}")))
                }
                e
            })
    };
    let code = match parse(json) {
        Err(code) => code,
        Ok(cli) => match run({
            colour(cli.color);
            cli
        }) {
            Ok(code) => code,
            // Whoever reads the answer has seen enough, as with `head`.
            Err(e) if e.name == "output-closed" => 0,
            Err(e) => {
                let e = late(e);
                report(&e, json);
                e.code
            }
        },
    };
    std::process::exit(code)
}
