//! Texts of the plain dialect. The key is the English text.

use std::sync::OnceLock;

const LANGUAGES: [(&str, &str); 3] = [
    ("en", include_str!("../locales/en.tsv")),
    ("es", include_str!("../locales/es.tsv")),
    ("pt-BR", include_str!("../locales/pt-BR.tsv")),
];

static CHOSEN: OnceLock<usize> = OnceLock::new();

pub fn choose(code: &str) {
    let code = code.trim().replace('_', "-").to_lowercase();
    let short = |code: &str| code.split('-').next().unwrap_or("").to_owned();
    let find = |fits: &dyn Fn(&str) -> bool| LANGUAGES.iter().position(|(name, _)| fits(&name.to_lowercase()));
    let chosen = if code.is_empty() {
        None
    } else {
        find(&|name| name == code).or_else(|| find(&|name| short(name) == short(&code)))
    };
    let _ = CHOSEN.set(chosen.unwrap_or(0));
}

fn find(table: &'static str, key: &str) -> Option<&'static str> {
    table
        .lines()
        .filter(|line| !line.starts_with('#'))
        .find_map(|line| line.split_once('\t').filter(|(name, _)| *name == key).map(|(_, text)| text))
}

pub fn tr(key: &'static str) -> &'static str {
    let chosen = LANGUAGES[*CHOSEN.get().unwrap_or(&0)].1;
    find(chosen, key).or_else(|| find(LANGUAGES[0].1, key)).unwrap_or(key)
}

/// In every language: the database keeps texts from earlier runs.
pub fn all(key: &'static str) -> impl Iterator<Item = &'static str> {
    LANGUAGES.iter().filter_map(move |(_, table)| find(table, key)).filter(|text| !text.is_empty())
}
