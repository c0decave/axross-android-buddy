//! The picture path's stages, one by one, on a 1080x2400 phone picture
//! (median of 30 runs): `screencap`'s raw output to a picture, the scale to
//! the GPU's limit, the black check, the changed-rows scan against the last
//! picture, a JPEG's decode.
//!
//! ```sh
//! cargo run --release --example bench_pic
//! ```

use std::time::Instant;

use axross_android_buddy::media::changed_rows;
use buddy_media::pic;

fn med(mut f: impl FnMut()) -> f64 {
    let mut v: Vec<f64> = (0..30)
        .map(|_| {
            let t = Instant::now();
            f();
            t.elapsed().as_secs_f64() * 1000.0
        })
        .collect();
    v.sort_by(f64::total_cmp);
    v[15]
}

fn main() {
    let (w, h) = (1080usize, 2400usize);
    let mut raw = Vec::new();
    for v in [w as u32, h as u32, 1, 0] {
        raw.extend_from_slice(&v.to_le_bytes());
    }
    raw.extend((0..w * h * 4).map(|i| ((i * 7) ^ (i >> 9)) as u8));
    let pic0 = pic::screencap_raw(&raw).unwrap();
    println!("| stage | ms |\n|---|---|");
    println!(
        "| screencap raw (RGBA) to a picture | {:.2} |",
        med(|| {
            std::hint::black_box(pic::screencap_raw(&raw).unwrap());
        })
    );
    println!(
        "| scale to 2048 (here: 1080x2400 to half) | {:.2} |",
        med(|| {
            std::hint::black_box(pic::fit(pic0.clone(), 2048));
        })
    );
    println!(
        "| clone of the picture (reference: one 10 MB copy) | {:.2} |",
        med(|| {
            std::hint::black_box(pic0.clone());
        })
    );
    println!(
        "| black check | {:.2} |",
        med(|| {
            std::hint::black_box(axross_android_buddy::messenger::is_black(
                pic0.bytes(),
                w,
                h,
            ));
        })
    );
    let a = egui::ColorImage::new([w, h], bytemuck::allocation::cast_vec(pic0.px.clone()));
    let mut b2 = a.clone();
    bytemuck::cast_slice_mut::<_, u8>(&mut b2.pixels)[(w * 1200 + 5) * 4] ^= 0xff;
    println!(
        "| changed rows, one row differs | {:.2} |",
        med(|| {
            std::hint::black_box(changed_rows(&a, &b2));
        })
    );
    println!(
        "| changed rows, same picture | {:.2} |",
        med(|| {
            std::hint::black_box(changed_rows(&a, &a.clone()));
        })
    );
    let jpg = buddy_media::encode_jpeg(&pic0.to_rgba(), 70).unwrap();
    println!(
        "| JPEG decode ({} KiB) | {:.2} |",
        jpg.len() / 1024,
        med(|| {
            std::hint::black_box(pic::jpeg(&jpg).unwrap());
        })
    );
}
