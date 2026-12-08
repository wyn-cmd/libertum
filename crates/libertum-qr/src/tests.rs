use super::*;

const URL: &str = "https://github.com/wyn-cmd/";

/// What a scanner reads out of `rows` drawn as black squares on white with a wide margin.
fn scan(rows: &[Vec<bool>]) -> Option<String> {
    const SCALE: usize = 8;
    const MARGIN: usize = 40;
    let side = rows.len() * SCALE + 2 * MARGIN;
    let mut image = image::GrayImage::from_pixel(side as u32, side as u32, image::Luma([255]));
    for (y, row) in rows.iter().enumerate() {
        for (x, dark) in row.iter().enumerate() {
            if *dark {
                for dy in 0..SCALE {
                    for dx in 0..SCALE {
                        image.put_pixel(
                            (MARGIN + x * SCALE + dx) as u32,
                            (MARGIN + y * SCALE + dy) as u32,
                            image::Luma([0]),
                        );
                    }
                }
            }
        }
    }
    decode(&image)
}

fn decode(image: &image::GrayImage) -> Option<String> {
    let mut prepared = rqrr::PreparedImage::prepare(image.clone());
    let grids = prepared.detect_grids();
    let (_, content) = grids.first()?.decode().ok()?;
    Some(content)
}

#[test]
fn every_level_scans_back_to_the_text() {
    for level in [Level::Low, Level::Medium, Level::Quartile, Level::High] {
        let qr = Qr::new(URL, level).unwrap();
        assert_eq!(
            scan(&qr.rows(QUIET_ZONE)).as_deref(),
            Some(URL),
            "{level:?}"
        );
    }
}

#[test]
fn the_png_is_a_scannable_picture_with_the_quiet_zone() {
    let qr = Qr::new(URL, Level::Medium).unwrap();
    let scale = qr.scale_for(300);
    let png = qr.png(scale);
    let image = image::load_from_memory(&png).unwrap().to_luma8();
    let side = (qr.size() + 2 * QUIET_ZONE) * scale;
    assert_eq!(image.dimensions(), (side as u32, side as u32));
    // The corner of the quiet zone is white and the first module of a finder pattern is black.
    assert_eq!(image.get_pixel(0, 0).0[0], 255);
    assert_eq!(
        image
            .get_pixel((QUIET_ZONE * scale) as u32, (QUIET_ZONE * scale) as u32)
            .0[0],
        0
    );
    assert_eq!(decode(&image).as_deref(), Some(URL));
}

#[test]
fn the_smallest_code_ignores_any_higher_level_a_smaller_code_could_have_had() {
    // Boosting would raise the level when it costs no size; the AO3 picture must stay at low.
    // A short text leaves room in version 1, so a boosting encoder would raise it to high.
    let low = Qr::smallest("A").unwrap();
    let boosted = Qr::new("A", Level::Low).unwrap();
    assert_eq!(low.version(), boosted.version());
    assert_ne!(
        low, boosted,
        "the boosted code carries more error correction"
    );
    // The URL fills version 2 at the lowest level, so there is nothing to raise.
    assert_eq!(
        Qr::smallest(URL).unwrap(),
        Qr::new(URL, Level::Low).unwrap()
    );
}

#[test]
fn an_empty_or_enormous_text_is_refused() {
    assert_eq!(Qr::new("", Level::Medium), Err(QrError::Empty));
    let huge = "a".repeat(MAX_BYTES + 1);
    assert_eq!(Qr::smallest(&huge), Err(QrError::TooLong));
    assert!(Qr::smallest(&"a".repeat(MAX_BYTES)).is_ok());
}

#[test]
fn text_with_non_ascii_characters_scans_back() {
    let text = "Mara \u{2014} caf\u{e9} \u{1f30a} \u{4e2d}\u{6587}";
    let qr = Qr::new(text, Level::Medium).unwrap();
    assert_eq!(scan(&qr.rows(QUIET_ZONE)).as_deref(), Some(text));
}

#[test]
fn rgba_matches_the_png_pixels() {
    let qr = Qr::new("A", Level::Low).unwrap();
    let (rgba, side) = qr.rgba(3);
    let png = image::load_from_memory(&qr.png(3)).unwrap().to_luma8();
    assert_eq!(png.dimensions(), (side, side));
    for (i, pixel) in rgba.chunks(4).enumerate() {
        let (x, y) = ((i as u32) % side, (i as u32) / side);
        assert_eq!(pixel[0], png.get_pixel(x, y).0[0]);
    }
}

#[test]
fn a_service_address_carries_the_percent_encoded_text_and_an_exact_size() {
    let text = "a b&c=d/é";
    let px = Service::pixels(text).unwrap();
    let go = Service::GoQr.url(text).unwrap();
    assert!(go.starts_with("https://api.qrserver.com/"), "{go}");
    assert!(go.contains("data=a%20b%26c%3Dd%2F%C3%A9&"), "{go}");
    assert!(go.contains(&format!("size={px}x{px}")), "{go}");
    assert!(go.contains("ecc=L"), "{go}");
    let gen_ = Service::QrGen.url(text).unwrap();
    assert!(gen_.starts_with("https://qrgenapp.com/"), "{gen_}");
    assert!(gen_.contains("data=a%20b%26c%3Dd%2F%C3%A9&"), "{gen_}");
    assert!(gen_.contains(&format!("size={px}&")), "{gen_}");
    assert_eq!(px % SERVICE_SCALE, 0, "whole pixels per module");
}

#[test]
fn a_service_address_is_all_url_safe_and_keeps_to_its_own_host() {
    for service in Service::ALL {
        let url = service.url("héllo wörld <script>\"'&?#").unwrap();
        assert!(url.starts_with(service.base()), "{url}");
        let rest = &url[service.base().len()..];
        assert!(
            rest.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-._~%=&".contains(&b)),
            "{url}"
        );
    }
}

#[test]
fn a_service_refuses_empty_and_oversize_text() {
    for service in Service::ALL {
        assert_eq!(service.url(""), None);
        assert_eq!(service.url(&"x".repeat(SERVICE_MAX_BYTES + 1)), None);
        assert!(service.url(&"x".repeat(SERVICE_MAX_BYTES)).is_some());
    }
}
