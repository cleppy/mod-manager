pub struct LoadOrder {
    pub lines: Vec<String>,
}

pub fn parse(text: &str) -> LoadOrder {
    if text.is_empty() {
        return LoadOrder { lines: Vec::new() };
    }
    let mut lines: Vec<String> = text
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line).to_string())
        .collect();
    if lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    LoadOrder { lines }
}

pub fn to_text(order: &LoadOrder) -> String {
    if order.lines.is_empty() {
        return String::new();
    }
    let mut text = order.lines.join("\n");
    text.push('\n');
    text
}

pub fn add(order: &mut LoadOrder, name: &str) {
    if has_name(order, name) {
        return;
    }
    if name == "dmf" {
        let at = order
            .lines
            .iter()
            .position(|line| mod_of(line).is_some())
            .unwrap_or(order.lines.len());
        order.lines.insert(at, name.to_string());
    } else {
        order.lines.push(name.to_string());
    }
}

pub fn disable(order: &mut LoadOrder, name: &str) {
    let disabled = disabled_line(name);
    for line in &mut order.lines {
        if line == name {
            *line = disabled.clone();
        }
    }
}

pub fn enable(order: &mut LoadOrder, name: &str) {
    let disabled = disabled_line(name);
    for line in &mut order.lines {
        if line == &disabled {
            *line = name.to_string();
        }
    }
}

pub fn remove(order: &mut LoadOrder, name: &str) {
    let disabled = disabled_line(name);
    order.lines.retain(|line| line != name && line != &disabled);
}

pub fn reorder(order: &mut LoadOrder, names: &[String]) {
    let mod_at: Vec<usize> = order
        .lines
        .iter()
        .enumerate()
        .filter_map(|(index, line)| mod_of(line).map(|_| index))
        .collect();
    if mod_at.is_empty() {
        return;
    }

    let mut before = vec![Vec::new(); mod_at.len()];
    let mut after = vec![Vec::new(); mod_at.len()];
    for (index, line) in order.lines.iter().enumerate() {
        if mod_of(line).is_some() {
            continue;
        }
        let Some((pos, is_before)) = nearest_mod(&mod_at, index) else {
            continue;
        };
        if is_before {
            before[pos].push(line.clone());
        } else {
            after[pos].push(line.clone());
        }
    }

    let mut seen = vec![false; mod_at.len()];
    let mut positions = Vec::new();
    for name in names {
        if let Some(pos) = mod_at.iter().enumerate().position(|(pos, index)| {
            !seen[pos] && mod_of(&order.lines[*index]).is_some_and(|(found, _)| found == name)
        }) {
            seen[pos] = true;
            positions.push(pos);
        }
    }
    for pos in 0..mod_at.len() {
        if !seen[pos] {
            positions.push(pos);
        }
    }

    let mut lines = Vec::new();
    for pos in positions {
        lines.append(&mut before[pos]);
        lines.push(order.lines[mod_at[pos]].clone());
        lines.append(&mut after[pos]);
    }
    order.lines = lines;
}

#[cfg(test)]
pub fn enabled_names(order: &LoadOrder) -> Vec<String> {
    order
        .lines
        .iter()
        .filter_map(|line| match mod_of(line) {
            Some((name, true)) => Some(name.to_string()),
            _ => None,
        })
        .collect()
}

pub fn is_enabled(order: &LoadOrder, name: &str) -> bool {
    order.lines.iter().any(|line| line == name)
}

fn disabled_line(name: &str) -> String {
    format!("--{name}")
}

fn has_name(order: &LoadOrder, name: &str) -> bool {
    order
        .lines
        .iter()
        .any(|line| mod_of(line).is_some_and(|(found, _)| found == name))
}

// A disabled mod is `--` plus the folder name. Anything else starting with `--` is a comment.
fn mod_of(line: &str) -> Option<(&str, bool)> {
    if let Some(name) = line.strip_prefix("--") {
        return is_mod_name(name).then_some((name, false));
    }
    is_mod_name(line).then_some((line, true))
}

fn is_mod_name(name: &str) -> bool {
    !name.is_empty() && !name.chars().any(char::is_whitespace)
}

fn nearest_mod(mod_at: &[usize], comment_index: usize) -> Option<(usize, bool)> {
    let mut best: Option<(usize, usize, bool)> = None;
    for (pos, line_index) in mod_at.iter().enumerate() {
        let is_before = comment_index < *line_index;
        let distance = comment_index.abs_diff(*line_index);
        let take = match best {
            None => true,
            Some((best_distance, _, best_before)) => {
                distance < best_distance || (distance == best_distance && is_before && !best_before)
            }
        };
        if take {
            best = Some((distance, pos, is_before));
        }
    }
    best.map(|(_, pos, is_before)| (pos, is_before))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dmf_goes_first_and_disable_keeps_comments() {
        let mut order = parse("-- section\nscoreboard\n");
        add(&mut order, "dmf");
        add(&mut order, "scoreboard");
        disable(&mut order, "scoreboard");
        assert_eq!(to_text(&order), "-- section\ndmf\n--scoreboard\n");
        assert_eq!(enabled_names(&order), vec!["dmf".to_string()]);
        assert!(!is_enabled(&order, "scoreboard"));
    }

    #[test]
    fn enable_restores_only_the_disabled_mod_line() {
        let mut order = parse("-- scoreboard stays\n--scoreboard\n");
        enable(&mut order, "scoreboard");
        assert_eq!(to_text(&order), "-- scoreboard stays\nscoreboard\n");
        assert!(is_enabled(&order, "scoreboard"));
        assert_eq!(enabled_names(&order), vec!["scoreboard".to_string()]);
    }

    #[test]
    fn remove_drops_mod_lines_and_keeps_comments() {
        let mut order = parse("-- section\nscoreboard\n--dmf\n-- tail\n");
        remove(&mut order, "scoreboard");
        remove(&mut order, "dmf");
        assert_eq!(to_text(&order), "-- section\n-- tail\n");
        assert!(!is_enabled(&order, "dmf"));
    }

    #[test]
    fn add_appends_and_does_not_move_an_existing_name() {
        let mut order = parse("-- section\nscoreboard\n--dmf\n-- tail\n");
        add(&mut order, "dmf");
        add(&mut order, "audio");
        assert_eq!(
            to_text(&order),
            "-- section\nscoreboard\n--dmf\n-- tail\naudio\n"
        );
    }

    #[test]
    fn blank_lines_stay_and_crlf_is_a_line_break() {
        let order = parse("-- section\r\n\r\nscoreboard\r\n");
        assert_eq!(to_text(&order), "-- section\n\nscoreboard\n");
    }

    #[test]
    fn reorder_moves_mods_and_keeps_comments_on_the_nearest_one() {
        let mut order =
            parse("-- header\ndmf\n-- near-dmf\n-- near-score\n--scoreboard\n-- tail\n");
        reorder(&mut order, &["scoreboard".to_string(), "dmf".to_string()]);
        assert_eq!(
            to_text(&order),
            "-- near-score\n--scoreboard\n-- tail\n-- header\ndmf\n-- near-dmf\n"
        );
        assert_eq!(enabled_names(&order), vec!["dmf".to_string()]);
        assert!(!is_enabled(&order, "scoreboard"));
    }

    #[test]
    fn reorder_keeps_unlisted_mods_and_does_not_add_unknown_names() {
        let mut order = parse("dmf\nscoreboard\naudio\n");
        reorder(
            &mut order,
            &[
                "audio".to_string(),
                "missing".to_string(),
                "dmf".to_string(),
            ],
        );
        assert_eq!(to_text(&order), "audio\ndmf\nscoreboard\n");
    }

    #[test]
    fn reorder_does_not_drop_comments_when_nothing_moves() {
        let mut order = parse("-- only a comment\n\n");
        reorder(&mut order, &["missing".to_string()]);
        assert_eq!(to_text(&order), "-- only a comment\n\n");
    }

    #[test]
    fn reorder_keeps_a_tied_comment_with_the_following_mod() {
        let mut order = parse("-- header\ndmf\n-- between\nscoreboard\n");
        reorder(&mut order, &["scoreboard".to_string(), "dmf".to_string()]);
        assert_eq!(to_text(&order), "-- between\nscoreboard\n-- header\ndmf\n");
    }
}
