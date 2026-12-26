#[derive(Debug, Clone)]
pub struct Guide {
    pub topic: &'static str,
    pub title: &'static str,
    pub summary: &'static str,
    pub body: &'static str,
}

const RAW_GUIDES: &[(&str, &str)] = &[
    ("animation", include_str!("../assets/guides/animation.md")),
    ("bpy", include_str!("../assets/guides/bpy.md")),
    (
        "level-design",
        include_str!("../assets/guides/level-design.md"),
    ),
    ("materials", include_str!("../assets/guides/materials.md")),
    ("retopology", include_str!("../assets/guides/retopology.md")),
    ("rigging", include_str!("../assets/guides/rigging.md")),
    ("scene", include_str!("../assets/guides/scene.md")),
];

fn parse_guide(topic: &'static str, text: &'static str) -> Guide {
    let mut title = topic;
    let mut summary = "";
    let mut body = text;
    if let Some(rest) = text.strip_prefix("---\n")
        && let Some((header, after)) = rest.split_once("\n---\n")
    {
        for line in header.lines() {
            if let Some((k, v)) = line.split_once(':') {
                match k.trim() {
                    "title" => title = v.trim(),
                    "summary" => summary = v.trim(),
                    _ => {}
                }
            }
        }
        body = after.trim_start();
    }
    Guide {
        topic,
        title,
        summary,
        body,
    }
}

pub fn all_guides() -> Vec<Guide> {
    RAW_GUIDES
        .iter()
        .map(|&(topic, text)| parse_guide(topic, text))
        .collect()
}

pub fn index() -> String {
    all_guides()
        .into_iter()
        .map(|g| format!("- {}: {}", g.topic, g.summary))
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn get(topic: &str) -> String {
    let needle = topic.trim().to_ascii_lowercase();
    for g in all_guides() {
        if g.topic == needle {
            return g.body.to_string();
        }
    }
    format!("No guide called {topic:?}. Available guides:\n{}", index())
}
