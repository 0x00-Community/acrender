use base64::Engine;

use super::{BrokenImage, ImageFacts, ImageFile};

// red, lime and a blue that is half transparent where the format has that, of 4 x 3 pixels
const GIF: &str = "R0lGODlhBAADAIEAAP8AAAAAAAAAAAAAACH/C05FVFNDQVBFMi4wAwEDAAAh+QQABQAAACwAAAAABAADAAAICAABCBxIUGBAACH5BAEBAAEALAAAAAAEAAMAgQD/AAAAAAAAAAAAAAgIAAEIHEhQYEAAIfkEAQwAAQAsAAAAAAQAAwCBAAD/AAAAAAAAAAAACAgAAQgcSFBgQAA7";
const GIF_ONCE: &str = "R0lGODlhBAADAIEAAP8AAAAAAAAAAAAAACH5BAAFAAAALAAAAAAEAAMAAAgIAAEIHEhQYEAAIfkEAQIAAQAsAAAAAAQAAwCBAP8AAAAAAAAAAAAACAgAAQgcSFBgQAAh+QQBDAABACwAAAAABAADAIEAAP8AAAAAAAAAAAAICAABCBxIUGBAADs=";
const GIF_NO_DELAY: &str = "R0lGODlhAgACAIEAAP8AAAAAAAAAAAAAACH/C05FVFNDQVBFMi4wAwEAAAAsAAAAAAIAAgAACAYAAQgEEBAAIfkEAQoAAQAsAAAAAAIAAgCBAP8AAAAAAAAAAAAACAYAAQgEEBAAOw==";
const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAQAAAADCAYAAAC09K7GAAAACGFjVEwAAAADAAAAAM7tusAAAAAaZmNUTAAAAAAAAAAEAAAAAwAAAAAAAAAAAAEAFAAA2suCgQAAABVJREFUeJxj/M/A8J8BCTAhc7AKAABhawIE+mMmywAAABpmY1RMAAAAAQAAAAQAAAADAAAAAAAAAAAAAAABAABmNSB+AAAAGWZkQVQAAAACeJxjZPjP8J8BCTAhc7AKAABgbAIEs4r86QAAABpmY1RMAAAAAwAAAAQAAAADAAAAAAAAAAAAAwAZAADeNnuPAAAAGGZkQVQAAAAEeJxjZGD438CABJiQOVgFAEgcAYUyUujkAAAAAElFTkSuQmCC";
const PNG_TWICE_MORE: &str = "iVBORw0KGgoAAAANSUhEUgAAAAQAAAADCAYAAAC09K7GAAAACGFjVEwAAAADAAAAA1fk63oAAAAaZmNUTAAAAAAAAAAEAAAAAwAAAAAAAAAAAAEAFAAA2suCgQAAABVJREFUeJxj/M/A8J8BCTAhc7AKAABhawIE+mMmywAAABpmY1RMAAAAAQAAAAQAAAADAAAAAAAAAAAAAQDIAADFK6QBAAAAGWZkQVQAAAACeJxjZPjP8J8BCTAhc7AKAABgbAIEs4r86QAAABpmY1RMAAAAAwAAAAQAAAADAAAAAAAAAAAAAwAZAADeNnuPAAAAGGZkQVQAAAAEeJxjZGD438CABJiQOVgFAEgcAYUyUujkAAAAAElFTkSuQmCC";
const PNG_WITH_ANOTHER: &str = "iVBORw0KGgoAAAANSUhEUgAAAAQAAAADCAYAAAC09K7GAAAACGFjVEwAAAACAAAAAYSKo+YAAAAVSURBVHicY/zPwPCfAQkwIXOwCgAAYWsCBPpjJssAAAAaZmNUTAAAAAAAAAAEAAAAAwAAAAAAAAAAAAEAFAAA2suCgQAAABlmZEFUAAAAAXicY2T4z/CfAQkwIXOwCgAAYGwCBIryUakAAAAaZmNUTAAAAAIAAAAEAAAAAwAAAAAAAAAAAAEAyAAAs86dPAAAABhmZEFUAAAAA3icY2Rg+N/AgASYkDlYBQBIHAGFW7VuvAAAAABJRU5ErkJggg==";
const WEBP: &str = "UklGRrQAAABXRUJQVlA4WAoAAAASAAAAAwAAAgAAQU5JTQYAAAAAAAAAAwBBTk1GKAAAAAAAAAAAAAMAAAIAADIAAAJWUDhMDwAAAC8DgAAABxD9j/4HIqL/AQBBTk1GKAAAAAAAAAAAAAMAAAIAAAUAAABWUDhMDwAAAC8DgAAAB9D/iP4HIqL/AQBBTk1GKAAAAAAAAAAAAAMAAAIAAHgAAAJWUDhMDwAAAC8DgAAQBxDR/wIGIqL/AQA=";
const BMP: &str = "Qk1aAAAAAAAAADYAAAAoAAAABAAAAAMAAAABABgAAAAAACQAAADEDgAAxA4AAAAAAAAAAAAAAAD/AAD/AAD/AAD/AAD/AAD/AAD/AAD/AAD/AAD/AAD/AAD/";

fn bytes(text: &str) -> Vec<u8> {
    base64::engine::general_purpose::STANDARD
        .decode(text)
        .unwrap()
}

fn whole(mime: &str, text: &str) -> ImageFile {
    let mut file = ImageFile::new(mime).unwrap();
    file.feed(&bytes(text), true);
    file
}

fn facts(
    animated: bool,
    again: Option<u32>,
    ms: &[u32],
) -> Result<Option<ImageFacts>, BrokenImage> {
    let lasts = ms.iter().map(|ms| ms * 1000).collect();
    Ok(Some(ImageFacts {
        animated,
        again,
        lasts,
    }))
}

fn colour(file: &mut ImageFile, index: usize) -> Option<[u8; 4]> {
    let picture = file.picture(index)?;
    Some(picture.data.data()[..4].try_into().unwrap())
}

const RED: Option<[u8; 4]> = Some([255, 0, 0, 255]);
const LIME: Option<[u8; 4]> = Some([0, 255, 0, 255]);
const HALF_BLUE: Option<[u8; 4]> = Some([0, 0, 255, 128]);
const BLUE: Option<[u8; 4]> = Some([0, 0, 255, 255]);

#[test]
fn a_file_says_how_long_its_pictures_last_and_how_often_it_plays() {
    let said = |mime, text| whole(mime, text).facts();
    assert_eq!(said("image/gif", GIF), facts(true, Some(3), &[50, 10, 120]));
    assert_eq!(
        said("image/gif", GIF_ONCE),
        facts(true, Some(0), &[50, 20, 120])
    );
    assert_eq!(
        said("image/gif", GIF_NO_DELAY),
        facts(true, None, &[0, 100])
    );
    assert_eq!(said("IMAGE/apng", PNG), facts(true, None, &[50, 0, 120]));
    assert_eq!(
        said("image/png", PNG_TWICE_MORE),
        facts(true, Some(2), &[50, 5, 120])
    );
    // the picture for those that show no animation is none of it
    assert_eq!(
        said("image/png", PNG_WITH_ANOTHER),
        facts(true, Some(0), &[50, 5])
    );
    assert_eq!(
        said("image/webp", WEBP),
        facts(true, Some(2), &[50, 5, 120])
    );
    assert_eq!(said("image/bmp", BMP), facts(false, Some(0), &[0]));
}

#[test]
fn pictures_are_decoded_in_any_order() {
    let mut gif = whole("image/gif", GIF);
    let got = [2, 0, 1, 1, 2, 3].map(|index| colour(&mut gif, index));
    assert_eq!(got, [BLUE, RED, LIME, LIME, BLUE, None]);
    let mut png = whole("image/png", PNG);
    let got = [0, 1, 2, 3, 1].map(|index| colour(&mut png, index));
    assert_eq!(got, [RED, LIME, HALF_BLUE, None, LIME]);
    let mut png = whole("image/png", PNG_WITH_ANOTHER);
    let got = [0, 1, 2].map(|index| colour(&mut png, index));
    assert_eq!(got, [LIME, HALF_BLUE, None]);
    let mut webp = whole("image/webp", WEBP);
    let got = [0, 2, 1].map(|index| colour(&mut webp, index));
    assert_eq!(got, [RED, HALF_BLUE, LIME]);
    assert_eq!(colour(&mut whole("image/bmp", BMP), 0), RED);
}

#[test]
fn a_file_is_read_as_it_comes_in() {
    for (mime, text) in [("image/gif", GIF), ("image/png", PNG)] {
        let all = bytes(text);
        let mut file = ImageFile::new(mime).unwrap();
        let mut seen = 0;
        for (at, byte) in all.iter().enumerate() {
            file.feed(&[*byte], at + 1 == all.len());
            let known = file.facts().unwrap().map_or(0, |facts| facts.lasts.len());
            if known > seen {
                assert_eq!(known, seen + 1, "{mime}");
                assert!(colour(&mut file, seen).is_some(), "{mime} {seen}");
                seen = known;
            }
        }
        assert_eq!(seen, 3, "{mime}");
    }
}

#[test]
fn a_broken_file_is_told_of() {
    for (mime, text) in [
        ("image/gif", GIF),
        ("image/png", PNG),
        ("image/webp", WEBP),
        ("image/bmp", BMP),
    ] {
        let all = bytes(text);
        let mut other = ImageFile::new(if mime == "image/png" {
            "image/gif"
        } else {
            "image/png"
        })
        .unwrap();
        other.feed(&all, false);
        assert_eq!(other.facts(), Err(BrokenImage), "{mime}");
        // cut anywhere, and with any byte changed, it gives what it gives and does not fail otherwise
        for at in 0..all.len() {
            let mut cut = ImageFile::new(mime).unwrap();
            cut.feed(&all[..at], true);
            _ = cut.facts();
            _ = cut.picture(1);
            let mut changed = all.clone();
            changed[at] ^= 0x55;
            let mut file = ImageFile::new(mime).unwrap();
            file.feed(&changed, true);
            if let Ok(Some(facts)) = file.facts() {
                _ = file.picture(facts.lasts.len());
            }
        }
    }
    assert!(ImageFile::new("image/svg+xml").is_none());
    assert!(ImageFile::new("image/png;a=b").is_none());
}
