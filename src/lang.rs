//! Compares language tags as media files and addons write them: `en`, `eng`, `en-US`, `pt_BR`.

/// ISO 639-1 code, then its ISO 639-2 codes (terminology, and bibliographic where it differs).
/// Plus codes of the same spoken language: `pob` (OpenSubtitles' Brazilian Portuguese), `nb` (Bokmål), `fil` (Filipino).
const CODES: &[&[&str]] = &[
    &["af", "afr"], &["am", "amh"], &["ar", "ara"], &["as", "asm"], &["az", "aze"], &["be", "bel"], &["bg", "bul"], &["bn", "ben"],
    &["bo", "bod", "tib"], &["br", "bre"], &["bs", "bos"], &["ca", "cat"], &["cs", "ces", "cze"], &["cy", "cym", "wel"], &["da", "dan"],
    &["de", "deu", "ger"], &["el", "ell", "gre"], &["en", "eng"], &["eo", "epo"], &["es", "spa"], &["et", "est"], &["eu", "eus", "baq"],
    &["fa", "fas", "per"], &["fi", "fin"], &["fo", "fao"], &["fr", "fra", "fre"], &["fy", "fry"], &["ga", "gle"], &["gd", "gla"], &["gl", "glg"],
    &["gu", "guj"], &["ha", "hau"], &["he", "heb"], &["hi", "hin"], &["hr", "hrv"], &["ht", "hat"], &["hu", "hun"], &["hy", "hye", "arm"],
    &["id", "ind"], &["ig", "ibo"], &["is", "isl", "ice"], &["it", "ita"], &["ja", "jpn"], &["jv", "jav"], &["ka", "kat", "geo"], &["kk", "kaz"],
    &["km", "khm"], &["kn", "kan"], &["ko", "kor"], &["ku", "kur"], &["ky", "kir"], &["la", "lat"], &["lb", "ltz"], &["lo", "lao"], &["lt", "lit"],
    &["lv", "lav"], &["mg", "mlg"], &["mi", "mri", "mao"], &["mk", "mkd", "mac"], &["ml", "mal"], &["mn", "mon"], &["mr", "mar"], &["ms", "msa", "may"],
    &["mt", "mlt"], &["my", "mya", "bur"], &["ne", "nep"], &["nl", "nld", "dut"], &["nn", "nno"], &["no", "nor", "nb", "nob"], &["oc", "oci"],
    &["or", "ori"], &["pa", "pan"], &["pl", "pol"], &["ps", "pus"], &["pt", "por", "pob"], &["ro", "ron", "rum"], &["ru", "rus"], &["sa", "san"],
    &["sd", "snd"], &["si", "sin"], &["sk", "slk", "slo"], &["sl", "slv"], &["so", "som"], &["sq", "sqi", "alb"], &["sr", "srp"], &["sv", "swe"],
    &["sw", "swa"], &["ta", "tam"], &["te", "tel"], &["tg", "tgk"], &["th", "tha"], &["tk", "tuk"], &["tl", "tgl", "fil"], &["tr", "tur"], &["tt", "tat"],
    &["ug", "uig"], &["uk", "ukr"], &["ur", "urd"], &["uz", "uzb"], &["vi", "vie"], &["xh", "xho"], &["yi", "yid"], &["yo", "yor"], &["zh", "zho", "chi"],
    &["zu", "zul"],
];

/// Whether two tags name the same language, ignoring region and script (`en-US` and `eng` match).
/// Tags that name no single language (empty, `und`, `mul`, `zxx`, `mis`) match nothing.
pub fn same(a: &str, b: &str) -> bool {
    let (a, b) = (primary(a), primary(b));
    a == b && !matches!(&*a, "" | "und" | "mul" | "zxx" | "mis")
}

/// Normalized region and script suffix. OpenSubtitles encodes the Brazilian region in the code itself.
pub(crate) fn variant(tag: &str) -> Option<String> {
    if tag.eq_ignore_ascii_case("pob") {
        Some("br".into())
    } else {
        tag.split_once(['-', '_']).map(|(_, variant)| variant.replace('_', "-").to_ascii_lowercase())
    }
}

/// The primary subtag, lowercase, as its ISO 639-1 code where the table has one.
fn primary(tag: &str) -> String {
    let p = tag.trim().split(['-', '_']).next().unwrap_or("").to_ascii_lowercase();
    CODES.iter().find(|c| c.contains(&&*p)).map_or(p, |c| c[0].into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_match_across_code_forms_and_regions() {
        for (a, b) in [("en", "eng"), ("EN-us", "eng"), ("fre", "fra"), ("fr", "fre"), ("pt_BR", "por"), ("pob", "pt"), ("ger", "de-AT"), ("fil", "tl"), ("nob", "no"), ("haw", "HAW"), (" en ", "en")] {
            assert!(same(a, b), "{a} {b}");
        }
        for (a, b) in [("en", "fr"), ("eng", "enm"), ("", ""), ("und", "und"), ("mul", "mul"), ("English", "en")] {
            assert!(!same(a, b), "{a} {b}");
        }
    }

    #[test]
    fn no_code_names_two_languages() {
        let mut all: Vec<_> = CODES.iter().flat_map(|c| c.iter()).collect();
        let n = all.len();
        all.sort();
        all.dedup();
        assert_eq!(all.len(), n);
    }
}
