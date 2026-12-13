// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The Windows capture backends' pixel conversions (pure, so they run on every platform).

use harmony_media::convert::{bgra_to_i420, nv12_to_i420, yuy2_to_i420};

#[test]
fn bgra_with_padded_rows_is_cropped_and_converted() {
    // 5x3 BGRx, stride 24: cropped to 4x2; white left half, black right half.
    let (w, h, stride) = (5u32, 3u32, 24usize);
    let mut data = vec![0u8; stride * h as usize];
    for r in 0..h as usize {
        for c in 0..2 {
            data[r * stride + c * 4..][..3].copy_from_slice(&[255, 255, 255]);
        }
    }
    let f = bgra_to_i420(&data, stride, w, h).unwrap();
    assert_eq!((f.width, f.height, f.y.len(), f.u.len()), (4, 2, 8, 2));
    assert_eq!(&f.y[..4], &[235, 235, 16, 16]);
    assert_eq!((f.u[0], f.v[0]), (128, 128));
    assert!(bgra_to_i420(&data[..10], stride, w, h).is_none());
    assert!(bgra_to_i420(&data, stride, 1, 1).is_none());
}

#[test]
fn bgra_primaries_get_their_chroma() {
    // 2x2 of pure red (BGRA: 0,0,255,255): BT.601 Y 82, U 90, V 240.
    let red = [0u8, 0, 255, 255].repeat(4);
    let f = bgra_to_i420(&red, 8, 2, 2).unwrap();
    assert_eq!(f.y, vec![82; 4]);
    assert!((i32::from(f.u[0]) - 90).abs() <= 1, "U {}", f.u[0]);
    assert!((i32::from(f.v[0]) - 240).abs() <= 1, "V {}", f.v[0]);
}

#[test]
fn nv12_planes_are_split() {
    // 4x2, stride 6: Y rows then one interleaved UV row.
    let mut data = vec![0u8; 6 * 2 + 6];
    for r in 0..2 {
        data[r * 6..r * 6 + 4].copy_from_slice(&[10, 20, 30, 40]);
    }
    data[12..16].copy_from_slice(&[100, 200, 110, 210]);
    let f = nv12_to_i420(&data, 6, 4, 2).unwrap();
    assert_eq!(&f.y[..4], &[10, 20, 30, 40]);
    assert_eq!(&f.y[4..], &[10, 20, 30, 40]);
    assert_eq!(f.u, vec![100, 110]);
    assert_eq!(f.v, vec![200, 210]);
    assert!(nv12_to_i420(&data[..10], 6, 4, 2).is_none());
}

#[test]
fn yuy2_luma_is_kept_and_chroma_comes_from_even_rows() {
    // 4x2, stride 8: row 0 Y 1,2,3,4 U 50,60 V 70,80; row 1 other chroma, ignored.
    let data = [
        1, 50, 2, 70, 3, 60, 4, 80, //
        5, 90, 6, 91, 7, 92, 8, 93,
    ];
    let f = yuy2_to_i420(&data, 8, 4, 2).unwrap();
    assert_eq!(f.y, vec![1, 2, 3, 4, 5, 6, 7, 8]);
    assert_eq!(f.u, vec![50, 60]);
    assert_eq!(f.v, vec![70, 80]);
}

#[test]
fn the_camera_mode_is_the_largest_that_fits_at_30_fps() {
    use harmony_media::convert::pick_mode;
    let modes = [
        (1920, 1080, 30),
        (1280, 720, 15),
        (1280, 720, 30),
        (640, 480, 30),
        (1280, 720, 60),
    ];
    assert_eq!(
        pick_mode(&modes, 1280, 720),
        Some(2),
        "720p, first at >= 30 fps"
    );
    assert_eq!(
        pick_mode(&[(1280, 720, 5), (1280, 720, 10)], 1280, 720),
        Some(1)
    );
    assert_eq!(pick_mode(&[(1920, 1080, 30)], 1280, 720), None);
    assert_eq!(pick_mode(&[], 1280, 720), None);
}
