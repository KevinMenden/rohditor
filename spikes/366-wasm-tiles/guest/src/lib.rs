//! Spike guest for #366: the same operations as `spike-ops`, exported as a component.

wit_bindgen::generate!({ path: "../wit", world: "adjustment" });

struct Adjustment;

impl Guest for Adjustment {
    fn process_tile(
        params: Vec<f32>,
        width: u32,
        height: u32,
        margin: u32,
        pixels: Vec<f32>,
    ) -> Vec<f32> {
        let mut out = vec![0.0; width as usize * height as usize * 3];
        #[cfg(feature = "identity")]
        {
            // Copy-only: measures the tiling and Canonical ABI overhead.
            let _ = (params, margin);
            out.copy_from_slice(&pixels);
        }
        #[cfg(not(any(feature = "spatial", feature = "identity")))]
        {
            let _ = margin;
            spike_ops::point(&params, &pixels, &mut out);
        }
        #[cfg(feature = "spatial")]
        spike_ops::spatial(
            &params,
            width as usize,
            height as usize,
            margin as usize,
            &pixels,
            &mut out,
        );
        out
    }
}

export!(Adjustment);
