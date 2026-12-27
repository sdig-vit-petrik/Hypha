//! What a node says of itself in `hypha top`: the badge of its state, and the rows of its
//! application checks (#121).

use hypha_sdk::health::{check_blocks, check_level_word};
use hypha_tools::theme::{ERR, MUTED, OK, WARN};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

/// The most checks shown line by line; the rest are counted.
const CHECK_LINES_SHOWN: usize = 4;

/// One line of a check that is not `OK`: its name, level and message.
pub(super) fn check_line_text(check: &hypha_sdk::msgs::hypha_msgs::NodeCheck) -> String {
    let word = check_level_word(check.level);
    if check.message.is_empty() {
        format!("{}: {word}", check.name)
    } else {
        format!("{}: {word} {}", check.name, check.message)
    }
}

/// The lines of the application's checks on the node card: each check that is not `OK`
/// (the failing ones first, at most [`CHECK_LINES_SHOWN`]) and a count of the rest; one
/// line when every check is `OK`; none when the node reports none.
pub(super) fn check_lines(state: &hypha_sdk::msgs::hypha_msgs::NodeState) -> Vec<Line<'static>> {
    use hypha_sdk::msgs::hypha_msgs::NodeCheck;
    let label = || Span::styled(" Check: ", Style::default().add_modifier(Modifier::BOLD));
    if state.checks.is_empty() {
        return Vec::new();
    }
    let mut unwell: Vec<&NodeCheck> =
        state.checks.iter().filter(|check| check.level != NodeCheck::OK).collect();
    if unwell.is_empty() {
        let text = format!("{} OK", state.checks.len());
        return vec![Line::from(vec![label(), Span::styled(text, Style::default().fg(OK))])];
    }
    unwell.sort_by_key(|check| !check_blocks(check));
    let mut lines: Vec<Line<'static>> = unwell
        .iter()
        .take(CHECK_LINES_SHOWN)
        .map(|check| {
            let color = if check_blocks(check) { ERR } else { WARN };
            let style = Style::default().fg(color).add_modifier(Modifier::BOLD);
            Line::from(vec![label(), Span::styled(check_line_text(check), style)])
        })
        .collect();
    if let Some(more) = unwell.len().checked_sub(CHECK_LINES_SHOWN).filter(|more| *more > 0) {
        lines
            .push(Line::styled(format!(" Check: ... and {more} more"), Style::default().fg(MUTED)));
    }
    lines
}

/// The badge of a node's card and its style: the state its step returned, and the reason.
pub(super) fn state_badge(st: &hypha_sdk::msgs::hypha_msgs::NodeState) -> (String, Style) {
    use hypha_sdk::msgs::hypha_msgs::NodeState;
    let (word, color) = match st.state {
        NodeState::READY => ("● READY", OK),
        NodeState::WAITING => ("▲ WAITING", WARN),
        NodeState::DEGRADED => ("✖ DEGRADED", ERR),
        _ => return ("[UNKNOWN STATE]".to_owned(), Style::default().fg(MUTED)),
    };
    let separator = if st.reason.is_empty() { "" } else { ": " };
    let badge = format!("[{word}{separator}{}]", st.reason);
    (badge, Style::default().fg(color).add_modifier(Modifier::BOLD))
}

#[cfg(test)]
#[path = "checks_tests.rs"]
mod tests;
