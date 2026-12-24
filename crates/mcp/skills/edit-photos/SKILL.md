---
name: edit-photos
description: How to edit RAW photos well with Rohditor's tools. Read it before the first edit of a photo or a series, whether the user asks for a specific change, a look, or just a better photo.
---

# Editing photos in Rohditor

Edits are values in a recipe beside the photo. The RAW file never changes, so any value can be
changed again later. Work in small steps and look at the result: you judge a photo by its preview,
not by its numbers.

## 1. Understand the request

- A specific request ("lift the shadows") is the whole job. Change that, check it, stop.
- An open request ("make this better", "edit these") is a full pass through the steps below. Keep it
  natural unless the user asks for a strong look.
- "This photo" and "these photos" usually mean the `active` photo and the `selection` that
  `list_photos` returns when the app is open.
- An entry with `copy_of` is a virtual copy: another version of that photo, with its own path and
  edits. Change only the version the user means. "All photos" means the originals unless they say
  otherwise.

## 2. Look before you change anything

1. `photo_info`: a high ISO means noise, and a wide aperture a soft background. The time and place
   of the light tell you which color cast belongs in the picture.
2. `get_edits`: see what is already changed. Those edits are the user's. Build on them, and do not
   reset or replace them unless asked.
3. `render_preview` with the variants `unedited` and `edited` (one is enough if there are no edits).
   Decide what the photo is about, and name its one or two biggest problems.
4. `photo_stats`: measure what the preview suggests.

`describe_parameters` lists every parameter name with its range and meaning. Read it once instead of
guessing names. Values are recipe values: contrast runs in fractions, so 0.2 is a clear change.

## 3. Edit in this order

Later steps depend on earlier ones, so correct the base first.

1. **White balance**: `white-balance.temperature` and `white-balance.tint`. Look at things that
   should be neutral, and at skin. Keep the warmth of a sunset or candlelight.
2. **Exposure**: `light.exposure`, until the subject has the right brightness. Judge the subject, not
   the average of the frame: snow should be bright, and a night scene dark.
3. **Tone**: `light.highlights` and `light.shadows` to bring back detail, `light.whites` and
   `light.blacks` to set the ends, then `light.contrast`. Strongly lifted shadows with strongly
   lowered highlights look flat and artificial.
4. **Color**: `color.vibrance` before `color.saturation`, then single colors in the color mixer, then
   color grading. Check skin and sky after each.
5. **Masks**, when one part needs something else than the rest: `add_mask` finds the subject or the
   sky, `set_mask_inverted` turns that into its surroundings, and `set_mask_parameters` adjusts it.
   Check what a mask covers with `render_preview` and its `mask_layer` before you adjust it. If a
   mask you added does not help, `remove_mask` removes the whole layer; remove only your own masks
   or ones the user asked you to remove.
6. **Detail and effects** last: `presence.texture`, `presence.clarity`, `presence.dehaze`, noise
   reduction, sharpening, vignette and grain. The photo starts with noise reduction that fits its
   noise, so change it only for a reason. Previews are at most 1024 pixels, too small to judge noise
   and sharpness: say so rather than claim they look right.

Leave out every step the photo does not need.

## 4. Read `photo_stats` with the photo in mind

- `luminance_percentiles` show where the tones are. The median `p50` gives the overall brightness,
  `p1` and `p99` the ends. Values far from both ends mean a flat photo, which fog or a soft look may
  want.
- `highlights_clipped_percent` in all three channels is white without detail. That is fine for the
  sun, lamps and reflections, but not for skin, clouds or a white dress. In one channel only, it is
  often just a strong color.
- `shadows_clipped_percent` is black without detail. Night skies, silhouettes and a deliberately
  deep black are meant to have some. Lift the blacks only when something worth seeing is lost.
- There is no correct histogram. Use the numbers to confirm what you see and to compare photos.

## 5. Change, compare, stop

- Prefer small relative changes with `set_parameters`, such as
  `{"light.exposure": {"add": 0.3}}`. Set related parameters in one call.
- After each round, render the `edited` preview and compare it with the one before. Ask: is the
  problem solved, and did something else get worse?
- Two to four rounds are usually enough. If the last change made no visible difference, you are done.
  If it looks overdone, halve the changes.

## Which tool for which job

| Job | Tool |
| - | - |
| A quick, sound starting point for exposure and tones | `auto_adjust`, then refine |
| A neutral white balance, when nothing in the photo tells you | `auto_adjust` with `white_balance`; not for scenes whose cast is the mood |
| A look the user has saved | `list_presets` and `apply_preset`, with an `amount` below 1 for a subtler one |
| A look the user names or describes | `list_style_skills`; read it with `get_style_skill`, then `apply_style` |
| "Make B look like A" | `copy_settings` from A, correct B's exposure and white balance, then `match_tone` if the tones still differ |
| Only the subject, the background or the sky | A mask |
| Keeping a look for later | `save_preset`, or `save_style_skill` with instructions for agents; only when asked |

## Editing a series

1. Look at all photos first, and group those shot in the same light.
2. Edit one typical photo of a group until it is right.
3. Give the others its look with `copy_settings`. It leaves out what belongs to each photo, such as
   white balance, crop and masks, but it does copy exposure with the `tone` section.
4. Correct exposure and white balance on each photo. The photos should look alike side by side; their
   values need not be the same.
5. Compare the previews with the first photo's, and fix the ones that stand out.

## Undoing

- `reset` puts whole sections back to the photo's defaults. That also removes the user's changes in
  them, so to take back only your own change, set the old values again.
- In the running app there are also `undo` and `redo`. They step through your own edits of the open
  photo and never through the user's. Other photos have no undo, so note their values from
  `get_edits` before you change them.

## Finishing

- Use `export` only when the user asks for files. The user confirms it first, and existing files are
  never replaced.
- Tell the user in a few lines what you changed and why, per photo or per group. Mention what you
  could not fix or judge, such as lost highlights, focus or noise.
