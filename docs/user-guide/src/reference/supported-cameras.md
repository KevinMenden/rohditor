# Supported cameras

The RAW files Rohditor can open. It looks at the kind of file, not at a list of camera models.

| Maker | Formats | Notes |
| --- | --- | --- |
| Sony | ARW | |
| Canon | CR2, CR3 | sRAW and mRAW are not supported. |
| Nikon | NEF | High Efficiency (HE, HE\*) and small-RAW files are not supported. |
| Panasonic | RW2 | 80 MP high-resolution mode files are not supported. |
| Adobe DNG | DNG | Mosaic and RGB linear DNGs (phones, drones, converters). Monochrome, floating-point and X-Trans DNGs are not supported. |

The sensor has to be a Bayer sensor, the usual kind. Fujifilm's X-Trans is a different one.

## Not supported yet

| Maker | Formats |
| --- | --- |
| Fujifilm | RAF |
| Olympus, OM System | ORF |
| Pentax | PEF |
| Leica | RWL |
| Hasselblad | 3FR, FFF |
| Phase One | IIQ |
| Sigma | X3F |

Files of these formats are left out of the library, and Rohditor tells you how many it skipped.

## Tips

- Is your camera's own format not supported? Try converting a photo to DNG. The table above says
  which DNG files work.
- Is a photo from a supported maker not opening?
  [Report it](https://github.com/KevinMenden/rohditor/issues) with the camera's model.
