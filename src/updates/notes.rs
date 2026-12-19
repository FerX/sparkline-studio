//! Bounded plain-text summaries of the published English and Italian bullet lists.
//! No links, images or markup from the body are executed or used as destinations.
#[derive(Debug, Default)]
pub(crate) struct Summary {
    pub released: Vec<String>,
    pub upcoming: Vec<String>,
}

#[derive(Debug)]
pub(crate) struct ReleaseNotes {
    pub tag: String,
    pub revision: u64,
    english: Summary,
    italian: Summary,
}

impl ReleaseNotes {
    pub(super) fn parse(tag: &str, revision: u64, body: Option<&str>) -> Option<Self> {
        let body = body?.trim();
        if body.is_empty() {
            return None;
        }
        let mut notes = Self {
            tag: tag.to_owned(),
            revision,
            english: Summary::default(),
            italian: Summary::default(),
        };
        let mut section = &mut notes.english;
        let mut upcoming = false;
        let mut skip = false;
        for line in body.lines().take(500).map(str::trim) {
            match line {
                "## Italiano" | "## English" => {
                    section = if line == "## Italiano" {
                        &mut notes.italian
                    } else {
                        &mut notes.english
                    };
                    upcoming = false;
                    skip = false;
                }
                "### In arrivo" | "### Coming soon" => {
                    upcoming = true;
                    skip = false;
                }
                "### Novità" | "### What's new" | "### What’s new" => {
                    upcoming = false;
                    skip = false;
                }
                l if l.starts_with("##") => skip = true,
                l if !skip => {
                    let Some(point) = l.strip_prefix("- ").or_else(|| l.strip_prefix("* ")) else {
                        continue;
                    };
                    let list = if upcoming {
                        &mut section.upcoming
                    } else {
                        &mut section.released
                    };
                    if list.len() >= 6 {
                        continue;
                    }
                    let mut chars = point.trim().chars().filter(|c| {
                        !c.is_control()
                            && !matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
                    });
                    let mut point = chars.by_ref().take(240).collect::<String>();
                    if chars.next().is_some() {
                        point.push('…');
                    }
                    if !point.is_empty() {
                        list.push(point);
                    }
                }
                _ => {}
            }
        }
        Some(notes)
    }

    pub fn summary(&self, italian: bool) -> &Summary {
        if italian && !(self.italian.released.is_empty() && self.italian.upcoming.is_empty()) {
            &self.italian
        } else {
            &self.english
        }
    }

    pub fn page(&self) -> String {
        format!("{}/tag/{}", super::RELEASES, self.tag)
    }
}
