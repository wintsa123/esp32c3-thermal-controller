//! OTA 镜像校验与一次性上传令牌。

mod common;

use common::{build_image, sample_hash_offset, sample_image};
use thermal_core::ota::{validate_image, ImageError, TokenError, UploadToken, TOKEN_TTL_SECS};
use thermal_core::OTA_IMAGE_MAX_BYTES;

#[test]
fn valid_image_is_accepted() {
    let image = sample_image();
    let info = validate_image(&image).expect("样例镜像应合法");
    assert_eq!(info.segment_count, 1);
    assert_eq!(info.entry_addr, 0x4038_0000);
    assert_eq!(info.length as usize, image.len());
}

#[test]
fn multi_segment_and_padded_images_are_accepted() {
    let image = build_image(
        &[(0x003F_4000, &[1, 2, 3, 4]), (0x3FC8_0000, &[5u8; 16])],
        0x4038_0000,
    );
    let info = validate_image(&image).expect("两段镜像应合法");
    assert_eq!(info.segment_count, 2);
    assert_eq!(info.length as usize, image.len());

    // 段数据长度非 4 字节对齐（5 字节 → 补齐到 8）
    let padded = build_image(&[(0x003F_4000, &[7u8; 5])], 0x4038_0000);
    assert!(validate_image(&padded).is_ok());

    // 尾部多余字节（分区填充）不影响规范长度
    let mut with_tail = sample_image();
    with_tail.extend_from_slice(&[0u8; 64]);
    let info = validate_image(&with_tail).expect("尾部填充可接受");
    assert_eq!(info.length as usize, 80);
}

#[test]
fn rejects_short_images() {
    assert_eq!(validate_image(&[]), Err(ImageError::TooShort));
    assert_eq!(validate_image(&[0xE9]), Err(ImageError::TooShort));
    assert_eq!(validate_image(&vec![0xE9; 56]), Err(ImageError::TooShort));
}

#[test]
fn rejects_oversized_images() {
    let oversized = vec![0u8; OTA_IMAGE_MAX_BYTES as usize + 1];
    assert_eq!(validate_image(&oversized), Err(ImageError::TooLong));
    assert!(OTA_IMAGE_MAX_BYTES == 1_966_080);
}

#[test]
fn rejects_bad_magic() {
    let mut image = sample_image();
    image[0] = 0x00;
    assert_eq!(validate_image(&image), Err(ImageError::BadMagic));

    let mut image = sample_image();
    image[0] = 0xE8;
    assert_eq!(validate_image(&image), Err(ImageError::BadMagic));
}

#[test]
fn rejects_bad_segment_count() {
    let mut image = vec![0u8; 64];
    image[0] = 0xE9;
    image[1] = 0;
    image[4..8].copy_from_slice(&0x4038_0000u32.to_le_bytes());
    assert_eq!(validate_image(&image), Err(ImageError::BadSegmentCount));

    image[1] = 17;
    assert_eq!(validate_image(&image), Err(ImageError::BadSegmentCount));
}

#[test]
fn rejects_bad_entry() {
    let image = build_image(&[(0x003F_4000, &[1, 2, 3, 4])], 0);
    assert_eq!(validate_image(&image), Err(ImageError::BadEntry));
}

#[test]
fn rejects_segment_overrun() {
    // 段声明数据长度远超缓冲区
    let mut image = sample_image();
    image[28..32].copy_from_slice(&0x00FF_FFFFu32.to_le_bytes());
    assert_eq!(validate_image(&image), Err(ImageError::SegmentOverrun));

    // 段头本身越过缓冲区末尾
    let mut image = sample_image();
    image[28..32].copy_from_slice(&0xFFFF_FFF0u32.to_le_bytes());
    assert_eq!(validate_image(&image), Err(ImageError::SegmentOverrun));

    // 16 个空段逐步吃掉缓冲区
    let mut image = vec![0u8; 64];
    image[0] = 0xE9;
    image[1] = 16;
    image[4..8].copy_from_slice(&0x4038_0000u32.to_le_bytes());
    assert_eq!(validate_image(&image), Err(ImageError::SegmentOverrun));
}

#[test]
fn rejects_bad_checksum() {
    // 段数据字节被改（段头 24..32、数据 32..37、校验字节在 40）
    let mut image = sample_image();
    image[33] ^= 0x01;
    assert_eq!(validate_image(&image), Err(ImageError::BadChecksum));

    // 校验字节本身被改
    let mut image = sample_image();
    image[40] ^= 0x55;
    assert_eq!(validate_image(&image), Err(ImageError::BadChecksum));

    // 头部保留区被改
    let mut image = sample_image();
    image[20] ^= 0x01;
    assert_eq!(validate_image(&image), Err(ImageError::BadChecksum));
}

#[test]
fn rejects_bad_hash() {
    let hash_offset = sample_hash_offset();
    assert_eq!(hash_offset, 48);

    // 校验字节之后的 16 字节对齐填充不参与 XOR 校验，但参与 SHA-256
    let mut tampered = sample_image();
    tampered[41] ^= 0x01;
    assert_eq!(validate_image(&tampered), Err(ImageError::BadHash));

    // 篡改 SHA-256 自身
    let mut tampered = sample_image();
    tampered[hash_offset + 31] ^= 0x80;
    assert_eq!(validate_image(&tampered), Err(ImageError::BadHash));

    // 截断到 SHA-256 中间
    let mut truncated = sample_image();
    truncated.truncate(hash_offset + 16);
    assert_eq!(validate_image(&truncated), Err(ImageError::TooShort));
}

#[test]
fn token_starts_unauthorized() {
    let token = UploadToken::new();
    assert!(!token.is_active(0));
    assert!(!token.is_active(u64::MAX));
    assert_eq!(token.hex().as_str(), "");
    assert_eq!(TOKEN_TTL_SECS, 300);
}

#[test]
fn token_five_minute_window() {
    let mut token = UploadToken::new();
    token.authorize([0x11u8; 16], 1_000);
    assert!(token.is_active(1_000));
    assert!(token.is_active(1_000 + TOKEN_TTL_SECS - 1));
    assert!(!token.is_active(1_000 + TOKEN_TTL_SECS));
    assert_eq!(
        token.consume("11111111111111111111111111111111", 1_000 + TOKEN_TTL_SECS),
        Err(TokenError::Expired)
    );
    // 过期后仍可核销（只要还没被用过）
    assert_eq!(
        token.consume("11111111111111111111111111111111", 1_000 + TOKEN_TTL_SECS - 1),
        Ok(())
    );
}

#[test]
fn token_is_single_use() {
    let mut token = UploadToken::new();
    token.authorize([0xABu8; 16], 0);
    let hex = token.hex();
    assert_eq!(hex.as_str(), "abababababababababababababababab");
    assert_eq!(token.consume(hex.as_str(), 0), Ok(()));
    assert!(!token.is_active(0));
    assert_eq!(
        token.consume("abababababababababababababababab", 0),
        Err(TokenError::AlreadyUsed)
    );
}

#[test]
fn token_mismatch_and_not_authorized() {
    let mut token = UploadToken::new();
    assert_eq!(
        token.consume("00000000000000000000000000000000", 0),
        Err(TokenError::NotAuthorized)
    );

    token.authorize([0x01u8; 16], 0);
    assert_eq!(token.consume("", 0), Err(TokenError::Mismatch));
    assert_eq!(token.consume("0101", 0), Err(TokenError::Mismatch));
    assert_eq!(
        token.consume("0101010101010101010101010101010g", 0),
        Err(TokenError::Mismatch)
    );
    assert_eq!(
        token.consume("02010101010101010101010101010101", 0),
        Err(TokenError::Mismatch)
    );
    // 大小写不敏感
    assert_eq!(
        token.consume("0101010101010101010101010101010A", 0),
        Err(TokenError::Mismatch)
    );
    assert_eq!(
        token.consume("01010101010101010101010101010101", 0),
        Ok(())
    );
}

#[test]
fn token_reauthorize_after_use() {
    let mut token = UploadToken::new();
    token.authorize([0xFFu8; 16], 0);
    assert_eq!(
        token.consume("ffffffffffffffffffffffffffffffff", 0),
        Ok(())
    );
    token.authorize([0x22u8; 16], 10);
    assert!(token.is_active(10));
    assert_eq!(token.hex().as_str(), "22222222222222222222222222222222");
    assert_eq!(
        token.consume("22222222222222222222222222222222", 10),
        Ok(())
    );
}

#[test]
fn token_hex_pads_nibbles() {
    let mut token = UploadToken::new();
    token.authorize(
        [
            0x00, 0x0F, 0xF0, 0xFF, 0x12, 0x34, 0x56, 0x78, 0x9A, 0xBC, 0xDE, 0xF0, 0x01, 0x02,
            0x03, 0x04,
        ],
        0,
    );
    assert_eq!(token.hex().as_str(), "000ff0ff123456789abcdef001020304");
    assert_eq!(token.hex().len(), 32);
}
