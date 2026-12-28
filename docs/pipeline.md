# What happens when a RAW is opened

Opening a file runs on the engine's background worker thread
(`crates/engine/src/coordinator/worker.rs`, jobs in `*_job.rs`). The UI shows the embedded JPEG first
and replaces it once the developed preview arrives. The steps up to `decode`
run one after another.

```mermaid
flowchart TD
    A["Open file<br/>RawlerDecoder::open: detect format"] --> B["probe<br/>metadata only, no pixel decode"]
    B --> C["Optics match<br/>Lensfun profile lookup"]
    C --> D["Embedded JPEG placeholder<br/>extract + decode + orient<br/>shown immediately"]
    D --> E["decode<br/>full sensor mosaic, u16, ~24 MP<br/>(rawler, Sony ARW decompression)"]
    E -->|RawReady| F["queue_preview<br/>newest request wins, older ones cancelled"]

    F --> G{"Preview cache hit?<br/>decoded / reconstructed /<br/>demosaiced / adjusted"}
    G -->|"adjusted hit"| Z["Copy cached image + histogram"]
    G -->|miss| H{"GPU sensor path<br/>available?"}

    subgraph SENSOR["Sensor development, always at full sensor resolution"]
        direction TB
        S1["Normalize<br/>crop, black/white level to f32 mosaic"] --> S2["Highlight handling<br/>Opposed by default; Clip optional"]
        S2 --> S3["Demosaic<br/>AMaZE default; RCD / MHC optional<br/>mosaic to full-size linear RGB"]
        S3 --> S4["Capture sharpening<br/>opt-in, masked Richardson-Lucy"]
    end

    H -->|"yes: wgpu"| GU["Upload mosaic to GPU<br/>run the same four stages in shaders"]
    GU --> SENSOR
    H -->|"no: CPU"| SENSOR

    SENSOR --> O["Optics correction<br/>distortion / vignetting / TCA, if a profile matched"]
    O --> R["Area-reduce to 2560 px long edge<br/>full-size image to preview size"]
    R --> CC["White balance + camera color matrix<br/>to Rec.2020 linear<br/>cached as the DemosaicedBase"]
    CC --> ADJ["Edit adjustments<br/>light, tone curve, color, HSL or black and white, grading, LUT"]
    ADJ --> OUT["Output conversion<br/>Rec.2020 to sRGB 8-bit<br/>+ histogram"]
    OUT --> UI["PreviewReady<br/>texture upload in the UI"]
    Z --> UI
```

Everything left of "Area-reduce" runs on the full ~24 MP sensor, not on the
2560 px preview, so a first open pays for normalize, highlight, demosaic, and
optics at full size. Once the base is cached, slider edits only re-run the
steps from "Edit adjustments" onwards on the small image.

The cache is layered (`crates/engine/src/preview_cache/`) so an edit re-runs only
what its recipe fields invalidate: changing exposure keeps the demosaiced base;
changing the highlight method or demosaic algorithm rebuilds from the decoded
mosaic. While plugin edits run, the frame before the plugins is kept too, so a plugin's slider
skips the per-pixel adjustments.
