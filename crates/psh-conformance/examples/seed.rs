//! Fills an account on a running server with what only the apps make: a few
//! photos in the Photos library (one a favourite) and a computer with a
//! synced folder. The browser tests use it.
//!
//! ```sh
//! echo "$PASSWORD" | cargo run -p psh-conformance --example seed -- \
//!     http://127.0.0.1:8080/ alice
//! ```

use std::io::Cursor;
use std::time::Duration;

use proton_drive_rs::{
    DeviceType, PhotoTag, PhotoUploadMetadata, ProtonDriveClient, ProtonPhotosClient, Thumbnail,
    ThumbnailType,
};
use proton_sdk::config::{ProtonClientConfiguration, RetryPolicy};
use proton_sdk::login::{self, Step};

/// An uncompressed 24-bit BMP of `size`×`size` pixels: a diagonal blend
/// between two colours. Browsers show it without any image library here.
fn picture(size: u32, from: [u8; 3], to: [u8; 3]) -> Vec<u8> {
    let row = (size * 3).div_ceil(4) * 4;
    let pixels = row * size;
    let mut out = Vec::with_capacity(54 + pixels as usize);
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&(54 + pixels).to_le_bytes());
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(&54u32.to_le_bytes());
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&size.to_le_bytes());
    out.extend_from_slice(&size.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&24u16.to_le_bytes());
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(&pixels.to_le_bytes());
    out.extend_from_slice(&[0; 16]);
    for y in 0..size {
        for x in 0..size {
            let t = (x + y) as f32 / (2 * size - 2).max(1) as f32;
            let mix = |a: u8, b: u8| (f32::from(a) + (f32::from(b) - f32::from(a)) * t) as u8;
            // BMP stores blue, green, red.
            out.extend_from_slice(&[
                mix(from[2], to[2]),
                mix(from[1], to[1]),
                mix(from[0], to[0]),
            ]);
        }
        out.resize(out.len() + (row - size * 3) as usize, 0);
    }
    out
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let (Some(url), Some(username)) = (args.next(), args.next()) else {
        return Err("usage: seed <base-url> <username>, password on stdin".into());
    };
    let mut password = String::new();
    std::io::stdin().read_line(&mut password)?;
    let config = ProtonClientConfiguration::new("external-drive-seed@0.1.0")
        .with_base_url(url)
        .with_request_timeout(Duration::from_secs(30))
        .with_retry_policy(RetryPolicy::disabled());
    let Step::Unlock(pending) = login::begin(config, &username, password.trim_end(), None).await?
    else {
        return Err("the seed account must not use two-factor authentication".into());
    };
    let unlocked = pending.unlock().await?;
    let drive =
        ProtonDriveClient::with_key_passphrases(&unlocked.session, unlocked.key_passphrases);

    let device = drive
        .create_device("Studio desktop", DeviceType::Linux)
        .await?;
    let documents = drive
        .create_folder(&device.root_folder_uid, "Documents", None)
        .await?;
    drive
        .upload_file(
            &documents,
            "notes.txt",
            "text/plain",
            b"synced from the desktop",
        )
        .await?;

    let photos = ProtonPhotosClient::from_drive_client(drive);
    let shots = [
        (
            "sunrise.bmp",
            1_717_200_000,
            [255, 140, 60],
            [232, 0, 95],
            true,
        ),
        (
            "harbour.bmp",
            1_717_300_000,
            [40, 120, 200],
            [16, 14, 16],
            false,
        ),
        (
            "meadow.bmp",
            1_704_100_000,
            [90, 180, 90],
            [255, 220, 120],
            false,
        ),
    ];
    for (name, captured, from, to, favorite) in shots {
        let image = picture(96, from, to);
        let thumbnail = picture(48, from, to);
        photos
            .upload_photo_from(
                name,
                "image/bmp",
                Cursor::new(image.clone()),
                image.len() as i64,
                vec![Thumbnail::new(ThumbnailType::Thumbnail, thumbnail)?],
                PhotoUploadMetadata {
                    capture_time: Some(captured),
                    tags: if favorite {
                        vec![PhotoTag::Favorite]
                    } else {
                        vec![]
                    },
                    ..PhotoUploadMetadata::default()
                },
                false,
            )
            .await?;
    }
    println!("seeded");
    Ok(())
}
