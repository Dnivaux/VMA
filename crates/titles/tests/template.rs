//! Templates of the native titles (Phase 8A step 4, ADR 0021 § 2): reading and checking,
//! values, layout into quads, animations.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use vma_titles::quad::InstanceKind;
use vma_titles::template::{Side, TemplateError};
use vma_titles::{
    AnimationPlan, Atlas, Atlases, Data, Fonts, GroupState, ImageAtlas, NoData, Phase, Template,
    Values, build, group_states,
};

/// A lower third: a bar wiped in, a name, a role, a logo, a clock faded in.
fn lower_third(logo: &str) -> String {
    format!(
        r##"{{
  "format": "vma-titre", "version": 1, "name": "Bandeau", "category": "general",
  "fields": [
    {{"name": "Nom", "kind": "text", "default": "{{player.name}}"}},
    {{"name": "Role", "kind": "text", "default": "Joueur"}},
    {{"name": "Couleur", "kind": "colour", "default": "#C81E2D"}},
    {{"name": "Logo", "kind": "image", "default": "{logo}"}}
  ],
  "elements": [
    {{"rect": {{"box": [80, 860, 900, 110], "radius": 12, "fill": "{{Couleur}}",
               "fill2": "#78101AFF", "gradient": "down", "outline": "#FFFFFF",
               "outline_width": 3, "group": "fond"}}}},
    {{"text": {{"box": [110, 865, 560, 100], "value": "{{Nom}}", "font": "Barlow Condensed Bold",
               "size": 64, "uppercase": true, "group": "texte"}}}},
    {{"text": {{"box": [110, 975, 560, 40], "value": "{{Role}} · {{match.venue}}", "size": 26,
               "group": "texte"}}}},
    {{"image": {{"box": [870, 867, 96, 96], "value": "{{Logo}}", "group": "texte"}}}},
    {{"clock": {{"box": [690, 865, 170, 100], "clock": 0, "format": "m:ss", "size": 56,
                "font": "Barlow Bold", "align": "right", "group": "texte"}}}}
  ],
  "animations": {{
    "in": [{{"group": "fond", "kind": "wipe", "from": "left", "ms": 300}},
           {{"group": "texte", "kind": "fade", "ms": 250, "delay_ms": 150}},
           {{"group": "texte", "kind": "slide", "from": "left", "ms": 250, "delay_ms": 150,
             "distance": 40}}],
    "out": [{{"group": "*", "kind": "fade", "ms": 250}}]
  }}
}}"##
    )
}

struct Show;

impl Data for Show {
    fn get(&self, name: &str) -> Option<String> {
        match name {
            "player.name" => Some("Élodie Faure".into()),
            "match.venue" => Some("Besançon".into()),
            _ => None,
        }
    }
}

fn logo_file() -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("vma-titles-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("logo.png");
    let picture =
        image::RgbaImage::from_fn(200, 100, |x, _| image::Rgba([255, (x % 256) as u8, 0, 255]));
    picture.save(&path).unwrap();
    path
}

#[test]
fn a_template_is_read_and_checked() {
    let t = Template::parse(&lower_third("")).unwrap();
    assert_eq!(t.name, "Bandeau");
    assert_eq!(t.groups(), ["", "fond", "texte"]);
    let bad = |json: String| Template::parse(&json).unwrap_err();
    let base = lower_third("");
    assert!(matches!(
        bad(base.replace("vma-titre", "autre")),
        TemplateError::Format(_)
    ));
    assert!(matches!(
        bad(base.replace(r#""version": 1"#, r#""version": 9"#)),
        TemplateError::Version(9)
    ));
    assert!(matches!(bad("not json".into()), TemplateError::NotJson(_)));
    let invalid = |json: String, what: &str| match Template::parse(&json) {
        Err(TemplateError::Invalid(m)) => assert!(m.contains(what), "{m}"),
        other => panic!("{what}: {other:?}"),
    };
    invalid(
        base.replace("{Role} ·", "{Fonction} ·"),
        "unknown {Fonction}",
    );
    invalid(
        base.replace(r#""name": "Role""#, r#""name": "Ro le""#),
        "letters, digits",
    );
    invalid(
        base.replace(r#""name": "Role""#, r#""name": "nom""#),
        "twice",
    );
    invalid(base.replace(r#""clock": 0"#, r#""clock": 40"#), "clock 40");
    invalid(
        base.replace(r#""group": "*""#, r#""group": "rien""#),
        "unknown group",
    );
    // An unknown key is refused, not ignored (a typo would silently do nothing).
    assert!(matches!(
        bad(base.replace(r#""radius": 12"#, r#""radius": 12, "raduis": 3"#)),
        TemplateError::NotJson(_)
    ));
    // Too many groups.
    let mut many = String::from(r#"{"format":"vma-titre","version":1,"name":"x","elements":["#);
    for g in 0..17 {
        if g > 0 {
            many.push(',');
        }
        many.push_str(&format!(
            r##"{{"rect":{{"box":[0,0,1,1],"fill":"#000000","group":"g{g}"}}}}"##
        ));
    }
    many.push_str("]}");
    invalid(many, "groups");
}

#[test]
fn values_come_from_the_title_then_the_show() {
    let t = Template::parse(&lower_third("")).unwrap();
    let mut values = Values::default();
    assert_eq!(
        values.field(&t, "Nom", &Show).as_deref(),
        Some("Élodie Faure")
    );
    assert_eq!(
        values.field(&t, "nom", &NoData).as_deref(),
        Some(""),
        "no data: empty"
    );
    values.0.insert("Nom".into(), "Zoë Martin".into());
    assert_eq!(
        values.field(&t, "Nom", &Show).as_deref(),
        Some("Zoë Martin")
    );
    assert_eq!(
        values.fill(&t, "{Role} · {match.venue}", &Show),
        "Joueur · Besançon"
    );
    assert_eq!(
        values.fill(&t, "{Role} {", &Show),
        "Joueur {",
        "an open brace stays"
    );
}

#[test]
fn a_template_is_laid_out_into_quads() {
    let logo = logo_file();
    let t = Template::parse(&lower_third(&logo.display().to_string().replace('\\', "/"))).unwrap();
    let fonts = Fonts::builtin();
    let (mut glyphs, mut images) = (Atlas::new(), ImageAtlas::new());
    let built = build(
        &t,
        &Values::default(),
        &Show,
        &fonts,
        Atlases {
            glyphs: &mut glyphs,
            images: &mut images,
        },
        1280,
        720,
    )
    .unwrap();
    assert!(built.problems.is_empty(), "{:?}", built.problems);
    let count = |kind: InstanceKind| {
        built
            .quads
            .iter()
            .filter(|q| q.ids[0] == kind as u32)
            .count()
    };
    assert_eq!(count(InstanceKind::Rect), 1);
    assert_eq!(count(InstanceKind::Image), 1);
    // m:ss: minutes (tens blank when zero, units), seconds tens and units.
    assert_eq!(count(InstanceKind::ClockDigit), 4);
    // « ÉLODIE FAURE » (11 glyphs, the space draws none), « Joueur · Besançon », and « : ».
    assert!(
        count(InstanceKind::Glyph) > 20,
        "{}",
        count(InstanceKind::Glyph)
    );
    // Scaled from the 1920 × 1080 canvas to 1280 × 720.
    let bar = built
        .quads
        .iter()
        .find(|q| q.ids[0] == InstanceKind::Rect as u32)
        .unwrap();
    let want = [
        80.0 * 2.0 / 3.0,
        860.0 * 2.0 / 3.0,
        600.0,
        110.0 * 2.0 / 3.0,
    ];
    assert!(
        bar.rect.iter().zip(want).all(|(a, b)| (a - b).abs() < 0.01),
        "{:?}",
        bar.rect
    );
    assert_eq!(bar.params[2], 1.0, "gradient downwards");
    assert_eq!(bar.ids[1], 1, "group « fond »");
    // The logo fitted in its box, centred: 96 × 48 of the canvas (2:1).
    let image = built
        .quads
        .iter()
        .find(|q| q.ids[0] == InstanceKind::Image as u32)
        .unwrap();
    assert!(
        (image.rect[2] - 64.0).abs() < 0.5 && (image.rect[3] - 32.0).abs() < 0.5,
        "{:?}",
        image.rect
    );
    // The group « texte » spans the name, the role, the logo and the clock.
    let texte = built.group_boxes[2];
    assert!(texte[1] < 600.0 && texte[1] + texte[3] > 670.0, "{texte:?}");
    // The clock's glyphs: one set, every digit placed.
    assert_eq!(built.digit_sets.len(), 1);
    assert!(
        built.digit_sets[0]
            .uv
            .iter()
            .all(|uv| uv[2] > 0.0 && uv[3] > 0.0)
    );
    assert!(images.take_dirty().is_some() && glyphs.take_dirty().is_some());
}

#[test]
fn what_cannot_be_drawn_is_said_not_fatal() {
    let t = Template::parse(&lower_third("/nulle/part/logo.png")).unwrap();
    let fonts = Fonts::builtin();
    let (mut glyphs, mut images) = (Atlas::new(), ImageAtlas::new());
    let mut values = Values::default();
    values.0.insert("Couleur".into(), "rouge".into());
    let built = build(
        &t,
        &values,
        &NoData,
        &fonts,
        Atlases {
            glyphs: &mut glyphs,
            images: &mut images,
        },
        1920,
        1080,
    )
    .unwrap();
    assert_eq!(built.problems.len(), 2, "{:?}", built.problems);
    assert!(built.problems[0].contains("rouge"));
    assert!(built.problems[1].contains("/nulle/part/logo.png"));
    assert!(
        !built
            .quads
            .iter()
            .any(|q| q.ids[0] == InstanceKind::Rect as u32),
        "no bar"
    );
}

#[test]
fn groups_animate_in_and_out() {
    let t = Template::parse(&lower_third("")).unwrap();
    let plan = AnimationPlan::new(&t);
    assert_eq!((plan.entry_ms, plan.exit_ms), (400, 250));
    let scale = [0.5, 0.5];
    let (fond, texte) = (1, 2);
    // At the start: the bar not wiped in yet, the text transparent and 40 canvas px to the left.
    let s = group_states(&plan, scale, Phase::Entering { ms: 0.0 });
    assert_eq!(s[fond].wipe, 0.0);
    assert_eq!(s[fond].wipe_from, Side::Left);
    assert_eq!(s[texte].opacity, 0.0);
    assert_eq!(s[texte].offset, [-20.0, 0.0]);
    assert_eq!(
        s[0],
        GroupState::SHOWN,
        "the unnamed group has no animation"
    );
    // Half way through the text's delay: the bar more than half there (eased out).
    let s = group_states(&plan, scale, Phase::Entering { ms: 150.0 });
    assert!(s[fond].wipe > 0.5 && s[fond].wipe < 1.0, "{}", s[fond].wipe);
    assert_eq!(s[texte].opacity, 0.0, "still waiting");
    // At the end: shown.
    let s = group_states(&plan, scale, Phase::Entering { ms: 400.0 });
    assert_eq!(s[fond], GroupState::SHOWN);
    assert_eq!(s[texte], GroupState::SHOWN);
    // Leaving: every group fades.
    let s = group_states(&plan, scale, Phase::Leaving { ms: 125.0 });
    assert!(
        s[fond].opacity > 0.0 && s[fond].opacity < 0.5,
        "{}",
        s[fond].opacity
    );
    let s = group_states(&plan, scale, Phase::Leaving { ms: 250.0 });
    assert!(s.iter().take(3).all(|g| g.opacity == 0.0));
    assert!(
        group_states(&plan, scale, Phase::Hidden)
            .iter()
            .all(|g| g.opacity == 0.0)
    );
}

/// A ticker: its text from the right edge of its box, copies every period, scrolled by the
/// shader from a shift that repeats once the first copy has crossed the box.
#[test]
fn a_ticker_is_laid_out_once_and_repeats() {
    let json = r##"{"format": "vma-titre", "version": 1, "name": "Défilant",
      "fields": [{"name": "Texte", "kind": "text", "default": "Un\nDeux"}],
      "elements": [{"ticker": {"box": [200, 1000, 1600, 60], "value": "{Texte}", "size": 34,
                               "speed": 200, "gap": 100, "group": "t"}}]}"##;
    let t = Template::parse(json).unwrap();
    let fonts = Fonts::builtin();
    let (mut glyphs, mut images) = (Atlas::new(), ImageAtlas::new());
    let built = build(
        &t,
        &Values::default(),
        &NoData,
        &fonts,
        Atlases {
            glyphs: &mut glyphs,
            images: &mut images,
        },
        960,
        540,
    )
    .unwrap();
    assert!(built.problems.is_empty(), "{:?}", built.problems);
    let ticker = built.tickers[0];
    // Half the canvas: box, speed and gap halved.
    assert_eq!(ticker.area, [100.0, 500.0, 800.0, 30.0]);
    assert_eq!(ticker.speed, 100.0);
    let width =
        vma_titles::advance(&fonts, fonts.find_or_default(""), "Un   •   Deux", 17.0).ceil();
    assert_eq!(ticker.period, width + 50.0);
    // Every glyph belongs to ticker 0 and starts at or right of the box's right edge.
    assert!(!built.quads.is_empty());
    assert!(built.quads.iter().all(|q| q.ids[2] == 1));
    let first = built
        .quads
        .iter()
        .map(|q| q.rect[0])
        .fold(f32::MAX, f32::min);
    assert!((900.0..905.0).contains(&first), "{first}");
    // Enough copies to fill the box while the first leaves it.
    let copies = (800.0 / ticker.period).ceil() as usize + 2;
    assert_eq!(built.quads.len() % copies, 0);
    // The shift: travelled distance until the box is crossed, then it repeats every period.
    let s = 1_000_000_000u64;
    assert_eq!(ticker.shift(0), 0.0);
    assert_eq!(ticker.shift(s), 100.0);
    assert_eq!(ticker.shift(8 * s), 800.0);
    let period_ns = (f64::from(ticker.period) / 100.0 * 1e9) as u64;
    assert!((ticker.shift(8 * s + period_ns) - 800.0).abs() < 0.01);
    assert!((ticker.shift(8 * s + period_ns / 2) - (800.0 + ticker.period / 2.0)).abs() < 0.01);
}

#[test]
fn a_ticker_is_checked() {
    let ticker = |extra: &str| {
        format!(
            r##"{{"format": "vma-titre", "version": 1, "name": "x", "elements": [
              {{"ticker": {{"box": [0, 0, 100, 40], "value": "a", "size": 20{extra}}}}}]}}"##
        )
    };
    assert!(Template::parse(&ticker("")).is_ok());
    for (extra, what) in [
        (r#", "speed": 0"#, "speed"),
        (r#", "gap": -1"#, "gap"),
        (r#", "font": "{Police}""#, "unknown {Police}"),
    ] {
        match Template::parse(&ticker(extra)) {
            Err(TemplateError::Invalid(m)) => assert!(m.contains(what), "{m}"),
            other => panic!("{extra}: {other:?}"),
        }
    }
    let one = r#"{"ticker": {"box": [0, 0, 100, 40], "value": "a", "size": 20}}"#;
    let five = format!(
        r#"{{"format": "vma-titre", "version": 1, "name": "x", "elements": [{}]}}"#,
        [one; 5].join(",")
    );
    match Template::parse(&five) {
        Err(TemplateError::Invalid(m)) => assert!(m.contains("tickers"), "{m}"),
        other => panic!("{other:?}"),
    }
}

/// A title's size and position: moved, and scaled around the centre of its content.
#[test]
fn a_template_is_placed_and_scaled() {
    let t = Template::parse(&lower_third("")).unwrap();
    // The content: x 80–980, y 860–1015 (the role's line goes below the bar).
    assert_eq!(t.content_box(), Some([80.0, 860.0, 900.0, 155.0]));
    assert_eq!(t.placed([0.0, 0.0], 1.0), t);
    let p = t.placed([100.0, -50.0], 0.5);
    // Centre (530, 937.5): the bar's left at 530 - 225 + 100, its top 937.5 - 38.75 - 50.
    match &p.elements[0] {
        vma_titles::template::Element::Rect(r) => {
            assert_eq!(r.area, [405.0, 848.75, 450.0, 55.0]);
            assert_eq!(r.radius, 6.0);
            assert_eq!(r.outline_width, 1.5);
        }
        other => panic!("{other:?}"),
    }
    match &p.elements[1] {
        vma_titles::template::Element::Text(x) => assert_eq!(x.size, 32.0),
        other => panic!("{other:?}"),
    }
    assert_eq!(p.animations.entry[2].distance, 20.0);
}

/// Hidden fields: the elements that show them are left out, the others kept.
#[test]
fn elements_of_hidden_fields_are_left_out() {
    let t = Template::parse(&lower_third("")).unwrap();
    assert_eq!(t.without(&[]), t);
    let w = t.without(&["role", "Logo"]);
    // The role's line and the logo go; the bar, the name and the clock stay.
    assert_eq!(w.elements.len(), t.elements.len() - 2);
    assert!(
        !w.elements
            .iter()
            .any(|e| matches!(e, vma_titles::template::Element::Image(_)))
    );
}

/// Phase 8B: an element drawn only when its condition has a value; the show's clocks.
#[test]
fn conditions_and_the_shows_clocks() {
    let json = r##"{
  "format": "vma-titre", "version": 1, "name": "Score",
  "elements": [
    {"text": {"box": [0, 0, 100, 40], "value": "{home.short}", "size": 30}},
    {"text": {"box": [0, 40, 100, 40], "value": "{home.suspension1.number}", "size": 30,
              "if": "{home.suspension1.number}"}},
    {"clock": {"box": [100, 40, 100, 40], "of": "home_suspension", "clock": 0, "size": 30,
               "if": "{home.suspension1.number}"}},
    {"clock": {"box": [100, 0, 100, 40], "of": "match", "size": 30}},
    {"clock": {"box": [200, 0, 100, 40], "clock": 3, "size": 30}}
  ]
}"##;
    let t = Template::parse(json).unwrap();
    assert_eq!(
        t.data_names(),
        ["home.short", "home.suspension1.number"],
        "each once, in order"
    );
    assert!(t.shows_match_clocks());
    let slots: Vec<u8> = t
        .elements
        .iter()
        .filter_map(|e| match e {
            vma_titles::template::Element::Clock(c) => Some(c.slot()),
            _ => None,
        })
        .collect();
    assert_eq!(slots, [34, 32, 3], "the show's after the title's 32");

    struct Suspended(bool);
    impl Data for Suspended {
        fn get(&self, name: &str) -> Option<String> {
            (self.0 && name == "home.suspension1.number").then(|| "7".to_owned())
        }
    }
    let values = Values::default();
    let fill_with = |data: &dyn Data| {
        let t = &t;
        let values = &values;
        t.shown(&|v| values.fill(t, v, data)).elements.len()
    };
    assert_eq!(
        fill_with(&Suspended(false)),
        3,
        "no suspension: its number and clock left out"
    );
    assert_eq!(fill_with(&Suspended(true)), 5);

    let bad = json.replace(r#""clock": 0, "size""#, r#""clock": 6, "size""#);
    assert!(
        matches!(Template::parse(&bad), Err(TemplateError::Invalid(m)) if m.contains("suspension 6")),
        "a team shows 6 suspensions at most"
    );
    let unknown = json.replace(
        r#""if": "{home.suspension1.number}"}},
    {"clock""#,
        r#""if": "{Inconnu}"}},
    {"clock""#,
    );
    assert!(
        Template::parse(&unknown).is_err(),
        "a condition names known values only"
    );
}
