//! Writes the example story used for the website screenshots in `site/assets`.
//! Run `cargo run -p libertum-app --example site_sample` and open `target/site-sample.lbtd` with `LIBERTUM_OPEN`.

use libertum_markdown::Markdown;
use libertum_model::{ChapterRef, Checklist, Scope, TimelineSpot};
use libertum_native::Native;

const STORY: &str = r#"# Chapter One: The Lantern Map

Wren unrolled the lantern map across the workbench and pinned its corners with four brass weights. The ink only showed by candlelight, so the shop stayed dark until the last customer had gone and the shutters were down.

### Rules of the Cartographers' Guild

The Guild had three rules, and Wren had broken **two** of them before breakfast. The third was the one that mattered: *never follow a map you did not draw yourself.*

- Mark every bridge before you cross it.
- Keep a second copy sealed in wax.
- Burn the draft once the route is walked.

### Supplies for the Crossing

| Item | Who carries it | Weight | Packed |
|---|---|---|---|
| *Lantern map* | Wren | 0.2 kg | Yes |
| Glass compass | Tamsin | 0.4 kg | Yes |
| Rope and pitons | Oskar | 6.5 kg | No |


# Chapter Two: Glass Over the Marsh

Fog lay so thick on the marsh that the reeds seemed to grow out of the sky. Tamsin held the glass compass at arm's length; its needle swung once, then pointed steadily at nothing anyone could see.

"That isn't north," Oskar said.

"No," said Tamsin. "It's the next bridge."

# Chapter Three: The Drowned Library

The library's lower floors had been under water for a century, but the reading room still had its lamps. Wren lit the nearest one and the map on her back began to glow through the canvas.

"#;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let document = Markdown::parse(STORY.as_bytes())?.into_document();

    let one = ChapterRef::new(0, "Chapter One: The Lantern Map");
    let two = ChapterRef::new(1, "Chapter Two: Glass Over the Marsh");
    let three = ChapterRef::new(2, "Chapter Three: The Drowned Library");
    let chapters = [one.clone(), two.clone(), three.clone()];

    // (point, story time, chapter it belongs to, already happened)
    let points = [
        (
            "Wren traces the route by candlelight",
            "Night 1, late evening",
            &one,
            true,
        ),
        (
            "The bell at Saint Ives rings ten",
            "Night 1, ten o'clock",
            &one,
            true,
        ),
        (
            "The crew sets out through the harbour gate",
            "Day 2, before dawn",
            &two,
            false,
        ),
        (
            "Tamsin's compass points at the hidden bridge",
            "Day 2, first light",
            &two,
            false,
        ),
        (
            "Oskar refuses to cross without rope",
            "Day 2, mid-morning",
            &two,
            false,
        ),
        (
            "Wren lights the reading room lamps",
            "Day 3, dusk",
            &three,
            false,
        ),
    ];

    let mut checklist = Checklist::default();
    let mut previous = None;
    for (text, time, chapter, happened) in points {
        let id = checklist
            .add_scoped(text, Scope::only(chapter.clone()))
            .ok_or("blank checklist point")?;
        checklist.set_when(id, time, Some(chapter.clone()));
        checklist.place(id, previous.map_or(TimelineSpot::End, TimelineSpot::After));
        if happened {
            checklist.set_happened(id, &chapters, true);
        }
        previous = Some(id);
    }

    let mut native = Native::new(document);
    native.set_checklist(checklist);
    std::fs::create_dir_all("target")?;
    let path = "target/site-sample.lbtd";
    let _ = std::fs::remove_file(path);
    native.save(path)?;
    println!("wrote {path}");
    Ok(())
}
