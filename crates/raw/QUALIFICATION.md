# RAW format qualification

A camera format (or a new body of a supported format) is supported once a handful of its files
pass this checklist. Run it on real files from several bodies and shooting modes: at least one
well exposed photo, one with large blown highlights, one portrait-orientation photo, and each
compression and crop mode the bodies offer. Keep the files in `testdata/private` (never committed),
and record the licence of any file taken from a public source such as raw.pixls.us.

```sh
cargo run --release -p rohditor-cli -- qualify-format testdata/private/<maker>/* --output <dir>
```

The command runs the automatic checks below, writes `report.md` (a pass/fail table and the details)
and `report.json`, and writes `<stem>--develop.jpg` (the default recipe, 2048 px) next to
`<stem>--camera.jpg` (the camera's own JPEG, upright) for the visual review. It exits with an error
when any file fails. WARN means it works but needs a look; it does not block support.

## Automatic checks

Each item is a column of the report.

| Item | Checks | Fails when |
| --- | --- | --- |
| decode | The decoder reads the sensor data. | The file is corrupt or not integer data. WARN when the decoder refuses it as unsupported (an unknown body, or a variant such as Canon sRAW): check that only the variants meant to be refused are. |
| layout | Dimensions, active area, crop and CFA pattern, validated as the pipeline validates them. | A crop lies outside the active area, or the CFA is not a 2x2 Bayer layout (X-Trans needs its own demosaic). |
| levels | Black and white levels against the data. | The data reaches 1.25x white or more: the white level is on the wrong scale (for example 12-bit white for 14-bit data). |
| saturation | Where each CFA channel saturates, from the top of its histogram, relative to the metadata white. | A channel clips below 0.99 of white, so highlight handling would not detect its clipping. |
| color matrix | The automatic camera color resolves; white-balanced neutral stays neutral. | No matrix, or neutral input comes out tinted. WARN when only the decoder's legacy fallback matrix exists. |
| white balance | As Shot gains to Temperature/Tint and back, unchanged and after a 1000 K, +0.1 tint edit. | The round trip changes the gains or the edit. WARN when As Shot has no coordinates. |
| camera match | The default render (Matched, camera look fitted) against the embedded JPEG on a coarse proxy: mean color error, the mean offset of the red-minus-green and blue-minus-green differences (a cast), and whether those differences follow the JPEG's red and blue or each other's. | Red and blue correlate crosswise (wrong CFA phase), a cast above 0.2 (white balance, matrix or black level), or a mean color error above 0.3. WARN for a cast above 0.15, an error above 0.2, or a monochrome camera JPEG (nothing to compare colors with). |
| highlights | Sites per channel that Opposed detects as clipped in the default develop. | A channel the saturation check found clipped has no affected sites. |
| optics | The lens name as decoded, matched against the bundled Lensfun database. | Never; WARN when the camera or lens is missing or ambiguous. |
| orientation | The orientation tag is read. | Never; WARN when it is missing. |
| preview | The embedded preview decodes and its upright aspect ratio matches the develop's (within 3%). | The aspects differ: the preview's or the RAW's orientation or crop is wrong. WARN when there is no preview (thumbnails then develop the RAW). |
| metadata | The capture facts of the info panel. | Capture time, camera, focal length, shutter, aperture or ISO is missing. |
| develop | The default recipe develops at full resolution on the CPU. | The pipeline refuses the file. |

On the Sony A6400 corpus, the Matched mean color error is 0.03 to 0.13, the cast at most 0.12, the
same-channel chroma correlation 0.65 to 0.99, and every channel saturates at 1.07 to 1.09x the
metadata white. With red and blue deliberately swapped, every file fails the camera match. On
raw.pixls.us Canon files, broken decodes show magenta casts of 0.25 and more.

Canon metadata white levels are wrong in both directions for many bodies (too low for the EOS 5D
Mark IV, 80D and M200, too high for the 50D and 1000D), so the decoder measures each color's white
level on the data of CR2 and CR3 files (`crates/raw/src/white_level.rs`). Colors that do not clip
share the level of those that do, since unrelated levels tint the photo. For those formats the
levels and saturation rows check that measurement rather than the metadata.

Nikon NEF qualified on 222 raw.pixls.us files from over 60 bodies (D1-era to Z6 III) without
format-specific corrections. High Efficiency NEFs (HE and HE*, from the Z 8, Z 9, Z f, Z5 II, Z50 II
and Z6 III) and small-RAW files are refused, and the D2H embeds only a 160x120 thumbnail.

Panasonic RW2 was qualified on 319 files (312 from raw.pixls.us) from over 80 bodies, with every
aspect ratio mode. RAW formats 3 and 4 (the `RawFormat` tag; most bodies until about 2020) need
corrections, in `crates/raw/src/panasonic/`: their black lies 15 codes above the stated level, dead
photosites are stored as 0, and `rawler` misreads a few photosites per 16 KiB of data, so Rohditor
unpacks them itself. At extended low ISOs the sensor saturates below the nominal white, so the white
level is measured there when the data passes the file's linearity limit. Later formats decode as
LibRaw does. High-resolution mode files (80 MP and more) exceed the pipeline's CPU memory limit and
are refused, and `rawler` does not know the S1 II, G97, FZ83 or the GM1S outside 4:3. Compact cameras rely on the lens corrections in their files, which Rohditor does not
apply yet, so their wide-angle photos show distortion and dark corners.

DNG was qualified on 207 raw.pixls.us files from cameras, phones, drones, CHDK and converters.
Mosaic DNGs develop. Phone and action-camera DNGs often clip below their declared white (Huawei
phones at 0.94), so DNG white levels are measured like Canon's. CHDK and phone DNGs calibrate
their matrices for EXIF light sources (Daylight, Tungsten), which map to D55 and A. RGB linear
DNGs (iPhone ProRAW, Samsung, Sigma, Adobe DNG Converter) develop without highlight handling or
demosaic. Refused are monochrome linear DNGs, floating-point DNGs, X-Trans DNGs, DNG compressions
`rawler` cannot read, lossless JPEG with restart markers (Samsung Expert RAW; `rawler` decodes
it to noise) and data behind a MapTable or MapPolynomial opcode (Adobe's lossy DNGs). Many of
these files lack capture facts (manual lenses, drones, cinema cameras), and some embed a preview
of a different crop or a broken one, so check those rows by eye.

Developing applies a DNG's `BaselineExposure` when it is positive. On 11 of these files that state one
(0.15 to 1.3 stops) and embed a camera JPEG, it brings the average difference in brightness between
Standard and the JPEG from 0.063 to 0.017. The Matched curve is fitted to the JPEG either way, but it
ends at white: where the exposure lifts highlights above it, the fit is a little worse (Sigma fp) or
refused, and the photo gets the typical camera look (Pentax Q, DJI FC4382). The first Blackmagic
cinema cameras state 2.1 stops, with which bright scenes open very bright. Negative values (Pentax,
Leica, Ricoh and CHDK, mostly -0.5) are ignored: as a plain gain they would turn clipped highlights gray, so
these files open with Standard about half a stop brighter than the camera's JPEG.

## Visual review

Open the report's images side by side and look for what the numbers cannot see:

- Color: skin, foliage, sky and saturated colors close to the camera JPEG (the look may differ,
  hues should not). No tint in neutral areas.
- Demosaic: no maze or zipper patterns on fine detail, no false color on edges.
- Highlights: blown areas neutral, without magenta or colored rings at their edges.
- Orientation and crop: the photo is upright and framed like the camera JPEG.

## Manual checks

- Open a few files in the desktop app with the GPU preview and export them on the GPU path; the
  library lists them with thumbnails.
- Compressed and lossless variants, and each crop or aspect mode the bodies offer, are covered by
  the files above.
- Multi-shot and pixel-shift files, and any variant the decoder cannot read, are refused with a
  clear message rather than developed wrongly.
- Dual-gain sensors or bodies with unusual white levels: check the saturation and levels rows
  across ISOs.

## When a format passes

Lift the format's gates (`SUPPORTED_EXTENSIONS` in `crates/raw/src/decoder.rs`, which the catalog
lists, and any format-specific decoder decision in `rawler_adapter.rs`) in the same PR, and note
the bodies and files that qualified it.
