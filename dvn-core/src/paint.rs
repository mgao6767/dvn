//! The colours of answers in a terminal. They add nothing but their codes, so the words
//! are the same without them.
use anstyle::{AnsiColor, Style};

pub(crate) const PLAIN: Style = Style::new();
pub(crate) const BOLD: Style = Style::new().bold();
pub(crate) const DIM: Style = Style::new().dimmed();
pub(crate) const GREEN: Style = AnsiColor::Green.on_default();
pub(crate) const RED: Style = AnsiColor::Red.on_default();
pub(crate) const YELLOW: Style = AnsiColor::Yellow.on_default();

/// What a word tells, which is the same colour in every command.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    /// It is new, or it is as it should be.
    Good,
    /// It is gone, lost, or wrong.
    Bad,
    /// It changed, or someone has to look at it.
    Care,
    /// It is read first.
    Strong,
    /// It is read last.
    Soft,
    Plain,
}
impl Tone {
    fn style(self) -> Style {
        match self {
            Self::Good => GREEN,
            Self::Bad => RED,
            Self::Care => YELLOW,
            Self::Strong => BOLD,
            Self::Soft => DIM,
            Self::Plain => PLAIN,
        }
    }
}
/// Whether an answer is coloured.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Paint(pub bool);
impl Paint {
    /// Text in a style, or as it is.
    pub(crate) fn style(self, style: Style, text: &str) -> String {
        match self.0 && style != PLAIN && !text.is_empty() {
            true => format!("{style}{text}{style:#}"),
            false => text.into(),
        }
    }
    pub fn tone(self, tone: Tone, text: &str) -> String {
        self.style(tone.style(), text)
    }
    /// The first word of an answer, which says how it went.
    pub fn head(self, tone: Tone, text: &str) -> String {
        self.style(tone.style().bold(), text)
    }
    pub fn soft(self, text: &str) -> String {
        self.tone(Tone::Soft, text)
    }
    pub fn strong(self, text: &str) -> String {
        self.tone(Tone::Strong, text)
    }
    /// The first digits of the ID of a commit.
    pub fn id(self, id: &str) -> String {
        self.tone(Tone::Care, &id[..id.len().min(12)])
    }
    /// The line that names a file that differs.
    pub fn title(self, kind: &str, line: &str) -> String {
        let style = match kind {
            "added" => GREEN.bold(),
            "removed" => RED.bold(),
            _ => BOLD,
        };
        self.style(style, line)
    }
    /// A command that can be run next. One that destroys something looks like it.
    pub fn command(self, purpose: &str, command: &str) -> String {
        let tone = match purpose.starts_with("destroy") {
            true => Tone::Bad,
            false => Tone::Strong,
        };
        self.tone(tone, command)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn colours_stand_around_the_text_or_are_not_there() {
        assert_eq!(Paint(false).head(Tone::Bad, "error"), "error");
        assert_eq!(Paint(true).tone(Tone::Good, "a b"), "\x1b[32ma b\x1b[0m");
        assert_eq!(Paint(true).tone(Tone::Plain, "a"), "a");
        assert_eq!(Paint(true).soft(""), "");
        assert_eq!(Paint(true).command("destroy them", "x"), "\x1b[31mx\x1b[0m");
        assert_eq!(Paint(true).command("keep them", "x"), "\x1b[1mx\x1b[0m");
    }
}
