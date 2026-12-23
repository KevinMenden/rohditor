//! Reading the `.cube` text format.
//!
//! The format is Adobe's "Cube LUT Specification 1.0", plus the `LUT_3D_INPUT_RANGE` line that
//! DaVinci Resolve writes in place of the domain. A keyword this module does not know is an
//! error rather than ignored: it may change what the table means (a video range, say), and a
//! wrong look is worse than a clear refusal.

use thiserror::Error;

use crate::cube::{CubeLut, MAX_CUBE_SIZE};

/// Largest file that is read. A 65-point table with ten digits a number takes about 11 MB.
pub const CUBE_MAX_FILE_BYTES: usize = 16 * 1024 * 1024;

/// Why a `.cube` file was refused. The text is shown to the user.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CubeError {
    #[error("the file is larger than {} MiB", CUBE_MAX_FILE_BYTES / (1024 * 1024))]
    TooLarge,
    #[error("it is or contains a 1D LUT; only plain 3D LUTs are supported")]
    OneDimensional,
    #[error("it has no LUT_3D_SIZE line before its table, so it is not a 3D .cube file")]
    NoSize,
    #[error("line {line}: the size must be a whole number from 2 to {MAX_CUBE_SIZE}")]
    Size { line: usize },
    #[error("line {line}: a second {keyword} line")]
    Repeated { line: usize, keyword: String },
    #[error("line {line}: expected {expected} finite numbers")]
    Numbers { line: usize, expected: usize },
    #[error("line {line}: \"{keyword}\" is not supported")]
    UnknownKeyword { line: usize, keyword: String },
    #[error("the end of the input domain must be above its start")]
    Domain,
    #[error("the table has {found} colors, but its size needs {expected}")]
    Count { expected: usize, found: usize },
}

impl CubeLut {
    /// Read a `.cube` file.
    ///
    /// # Errors
    ///
    /// Returns a [`CubeError`] that says what is wrong with the file.
    pub fn parse(bytes: &[u8]) -> Result<Self, CubeError> {
        // Before anything is allocated for the contents.
        if bytes.len() > CUBE_MAX_FILE_BYTES {
            return Err(CubeError::TooLarge);
        }
        // Titles and comments come in any encoding; the rest is ASCII.
        let text = String::from_utf8_lossy(bytes);
        let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
        let mut file = CubeFile::default();
        for (index, line) in text.lines().enumerate() {
            file.read_line(index + 1, line.trim())?;
        }
        file.finish()
    }
}

/// What was read so far.
#[derive(Default)]
struct CubeFile {
    title: Option<String>,
    size: Option<usize>,
    domain_min: Option<[f32; 3]>,
    domain_max: Option<[f32; 3]>,
    table: Vec<[f32; 3]>,
    /// Rows found, also those beyond the size, which are not stored.
    rows: usize,
}

impl CubeFile {
    fn read_line(&mut self, line: usize, text: &str) -> Result<(), CubeError> {
        if text.is_empty() || text.starts_with('#') {
            return Ok(());
        }
        let (keyword, rest) = text
            .split_once(|c: char| c.is_ascii_whitespace())
            .unwrap_or((text, ""));
        match keyword {
            "TITLE" => {
                let title = rest.trim().trim_matches('"').trim();
                self.title = (!title.is_empty()).then(|| title.to_owned());
                Ok(())
            }
            "LUT_3D_SIZE" => {
                let size = (rest.trim().parse().ok())
                    .filter(|size| (2..=MAX_CUBE_SIZE).contains(size))
                    .ok_or(CubeError::Size { line })?;
                set_once(&mut self.size, size, line, keyword)
            }
            "LUT_1D_SIZE" | "LUT_1D_INPUT_RANGE" => Err(CubeError::OneDimensional),
            "DOMAIN_MIN" => set_once(&mut self.domain_min, numbers(line, rest)?, line, keyword),
            "DOMAIN_MAX" => set_once(&mut self.domain_max, numbers(line, rest)?, line, keyword),
            "LUT_3D_INPUT_RANGE" => {
                let [min, max] = numbers(line, rest)?;
                set_once(&mut self.domain_min, [min; 3], line, keyword)?;
                set_once(&mut self.domain_max, [max; 3], line, keyword)
            }
            _ if keyword.starts_with(|c: char| c.is_ascii_alphabetic())
                && keyword.parse::<f32>().is_err() =>
            {
                Err(CubeError::UnknownKeyword {
                    line,
                    // The file may be anything, so the message stays short.
                    keyword: keyword.chars().take(40).collect(),
                })
            }
            _ => self.read_row(numbers(line, text)?),
        }
    }

    fn read_row(&mut self, color: [f32; 3]) -> Result<(), CubeError> {
        let expected = self.size.ok_or(CubeError::NoSize)?.pow(3);
        self.rows += 1;
        if self.rows <= expected {
            self.table.push(color);
        }
        Ok(())
    }

    fn finish(self) -> Result<CubeLut, CubeError> {
        let size = self.size.ok_or(CubeError::NoSize)?;
        let expected = size.pow(3);
        if self.rows != expected {
            return Err(CubeError::Count {
                expected,
                found: self.rows,
            });
        }
        let domain_min = self.domain_min.unwrap_or([0.0; 3]);
        let domain_max = self.domain_max.unwrap_or([1.0; 3]);
        // The width must be finite too, since lookups divide by it.
        let usable = |(min, max): (f32, f32)| max > min && (max - min).is_finite();
        if !domain_min.into_iter().zip(domain_max).all(usable) {
            return Err(CubeError::Domain);
        }
        Ok(CubeLut {
            title: self.title,
            size,
            domain_min,
            domain_max,
            table: self.table,
        })
    }
}

fn set_once<T>(
    field: &mut Option<T>,
    value: T,
    line: usize,
    keyword: &str,
) -> Result<(), CubeError> {
    if field.replace(value).is_some() {
        return Err(CubeError::Repeated {
            line,
            keyword: keyword.to_owned(),
        });
    }
    Ok(())
}

/// Exactly `N` finite numbers separated by whitespace.
fn numbers<const N: usize>(line: usize, text: &str) -> Result<[f32; N], CubeError> {
    let error = CubeError::Numbers { line, expected: N };
    let mut values = [0.0; N];
    let mut words = text.split_ascii_whitespace();
    for value in &mut values {
        match words.next().map(str::parse::<f32>) {
            Some(Ok(number)) if number.is_finite() => *value = number,
            _ => return Err(error),
        }
    }
    if words.next().is_some() {
        return Err(error);
    }
    Ok(values)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Eight different colors: the row number in red, and its double and half.
    const ROWS: &str = "0 0 0\n1 2 .5\n2 4 1\n3 6 1.5\n4 8 2\n5 10 2.5\n6 12 3\n7 14 3.5\n";

    fn parse(text: &str) -> Result<CubeLut, CubeError> {
        CubeLut::parse(text.as_bytes())
    }

    fn error(text: &str) -> CubeError {
        parse(text).expect_err(text)
    }

    #[test]
    fn reads_titles_comments_domains_and_line_endings() {
        let text = format!(
            "\u{feff}# made by hand\nTITLE \"Warm  Film\"\n\nLUT_3D_SIZE 2\nDOMAIN_MIN -1 0 0\n\
             DOMAIN_MAX 1 2 1e0\n# table\n{ROWS}\n"
        )
        .replace('\n', "\r\n");
        let lut = parse(&text).expect("valid file");
        assert_eq!(lut.title(), Some("Warm  Film"));
        assert_eq!(lut.size(), 2);
        assert_eq!(lut.domain_min, [-1.0, 0.0, 0.0]);
        assert_eq!(lut.domain_max, [1.0, 2.0, 1.0]);
        assert_eq!(lut.table[5], [5.0, 10.0, 2.5]);
    }

    #[test]
    fn red_changes_fastest_in_the_file() {
        let lut = parse(&format!("LUT_3D_SIZE 2\n{ROWS}")).expect("valid file");
        assert_eq!(lut.title(), None);
        assert_eq!(lut.sample([1.0, 0.0, 0.0]), [1.0, 2.0, 0.5]);
        assert_eq!(lut.sample([0.0, 1.0, 0.0]), [2.0, 4.0, 1.0]);
        assert_eq!(lut.sample([0.0, 0.0, 1.0]), [4.0, 8.0, 2.0]);
    }

    #[test]
    fn reads_the_input_range_of_resolve() {
        let lut = parse(&format!(
            "LUT_3D_SIZE 2\nLUT_3D_INPUT_RANGE 0.0 2.0\n{ROWS}"
        ))
        .expect("valid file");
        assert_eq!((lut.domain_min, lut.domain_max), ([0.0; 3], [2.0; 3]));
    }

    #[test]
    fn refuses_1d_tables_alone_or_in_front_of_a_3d_one() {
        for text in [
            "LUT_1D_SIZE 2\n0 0 0\n1 1 1\n".to_owned(),
            format!("LUT_1D_SIZE 2\nLUT_3D_SIZE 2\n0 0 0\n1 1 1\n{ROWS}"),
        ] {
            assert_eq!(error(&text), CubeError::OneDimensional);
        }
    }

    #[test]
    fn refuses_a_wrong_number_of_colors() {
        for (rows, found) in [("", 0), ("0 0 0\n", 1), (&format!("{ROWS}0 0 0\n"), 9)] {
            let expected = 8;
            assert_eq!(
                error(&format!("LUT_3D_SIZE 2\n{rows}")),
                CubeError::Count { expected, found }
            );
        }
    }

    #[test]
    fn refuses_missing_repeated_and_impossible_sizes() {
        assert_eq!(error(""), CubeError::NoSize);
        assert_eq!(error(ROWS), CubeError::NoSize);
        for size in ["1", "66", "-2", "2.5", "", "99999999999999999999"] {
            assert_eq!(
                error(&format!("LUT_3D_SIZE {size}\n{ROWS}")),
                CubeError::Size { line: 1 },
                "{size}"
            );
        }
        assert!(matches!(
            error("LUT_3D_SIZE 2\nLUT_3D_SIZE 3\n"),
            CubeError::Repeated { line: 2, .. }
        ));
    }

    #[test]
    fn refuses_rows_that_are_not_three_finite_numbers() {
        for row in ["nan 0 0", "0 inf 0", "0 0 1e99", "0 0", "0 0 0 0", "0 x 0"] {
            assert_eq!(
                error(&format!("LUT_3D_SIZE 2\n0 0 0\n{row}\n")),
                CubeError::Numbers {
                    line: 3,
                    expected: 3
                },
                "{row}"
            );
        }
    }

    #[test]
    fn refuses_an_empty_or_reversed_domain() {
        for domain in [
            "DOMAIN_MAX 1 0 1",
            "DOMAIN_MIN 0 0 2",
            "LUT_3D_INPUT_RANGE 1 0",
            "LUT_3D_INPUT_RANGE -3e38 3e38",
        ] {
            assert_eq!(
                error(&format!("LUT_3D_SIZE 2\n{domain}\n{ROWS}")),
                CubeError::Domain,
                "{domain}"
            );
        }
    }

    #[test]
    fn refuses_unknown_keywords_other_files_and_huge_ones() {
        assert_eq!(
            error(&format!("LUT_3D_SIZE 2\nLUT_IN_VIDEO_RANGE\n{ROWS}")),
            CubeError::UnknownKeyword {
                line: 2,
                keyword: "LUT_IN_VIDEO_RANGE".to_owned()
            }
        );
        assert!(CubeLut::parse(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR").is_err());
        assert_eq!(
            CubeLut::parse(&vec![b'#'; CUBE_MAX_FILE_BYTES + 1]),
            Err(CubeError::TooLarge)
        );
    }
}
