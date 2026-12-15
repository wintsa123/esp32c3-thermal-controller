//! OTA 镜像校验（真实镜像夹具 + 合成镜像 + 流式校验器一致性）与一次性上传令牌。

mod common;

const REAL_IMAGE: &[u8] = include_bytes!("data/esp_app_c3.bin");

use common::{
    build_image, image_checksum, sample_checksum_offset, sample_hash_offset, sample_image,
    IMAGE_MAGIC, REAL_IMAGE_ALIGNED, REAL_IMAGE_LEN, REAL_IMAGE_UNPADDED,
};
use sha2::{Digest, Sha256};
use thermal_core::ota::{
    validate_image, ImageError, ImageValidator, TokenError, UploadToken, TOKEN_TTL_SECS,
};
use thermal_core::OTA_IMAGE_MAX_BYTES;

/// 流式校验（忽略中途错误，由 finish 定论，保证与整包校验同一结论）。
fn stream_check(bytes: &[u8], chunk_size: usize, max_len: u32) -> Result<(), ImageError> {
    assert!(chunk_size > 0);
    let mut validator = ImageValidator::new(max_len);
    for chunk in bytes.chunks(chunk_size) {
        let _ = validator.update(chunk);
    }
    assert_eq!(validator.received(), bytes.len() as u32);
    validator.finish().map(|_| ())
}

/// 与整包校验对比（含错误种类）。
fn assert_matches_validate_image(bytes: &[u8], label: &str) {
    let expected = validate_image(bytes).map(|_| ());
    for chunk_size in [1usize, 7, 13, 4096, 65_536] {
        assert_eq!(
            stream_check(bytes, chunk_size, OTA_IMAGE_MAX_BYTES),
            expected,
            "{label}：分片 {chunk_size} 的流式结果与整包不一致"
        );
    }
}

// ---------------------------------------------------------------- 真实镜像夹具

#[test]
fn real_esp32_c3_image_is_accepted() {
    assert_eq!(REAL_IMAGE.len(), REAL_IMAGE_LEN);
    assert_eq!(REAL_IMAGE[0], IMAGE_MAGIC);
    assert_eq!(REAL_IMAGE[1], 5);

    let info = validate_image(REAL_IMAGE).expect("真实 espflash 产物必须通过校验");
    assert_eq!(info.segment_count, 5);
    assert_eq!(info.entry_addr, 0x4201_0072);
    assert_eq!(info.length as usize, REAL_IMAGE_LEN);
    assert_eq!(info.length as usize, REAL_IMAGE_ALIGNED + 32);
}

#[test]
fn real_image_layout_matches_esp_idf_rules() {
    // unpadded = 24 + Σ(8 + data_len)；aligned = (unpadded + 1 + 15) & ~15
    assert_eq!(REAL_IMAGE_UNPADDED, 139_680);
    assert_eq!(REAL_IMAGE_ALIGNED, 139_696);

    // 校验字节位于对齐块的最后一个字节，且等于 0xEF ^ 所有段数据字节
    let computed = image_checksum(REAL_IMAGE);
    assert_eq!(REAL_IMAGE[REAL_IMAGE_ALIGNED - 1], computed);
    // 对齐填充为零
    assert!(REAL_IMAGE[REAL_IMAGE_UNPADDED..REAL_IMAGE_ALIGNED - 1]
        .iter()
        .all(|byte| *byte == 0));

    // SHA-256 覆盖 [0, aligned)，与紧随其后的 32 字节一致
    let mut hasher = Sha256::new();
    hasher.update(&REAL_IMAGE[..REAL_IMAGE_ALIGNED]);
    let digest = hasher.finalize();
    let digest_bytes: &[u8] = digest.as_ref();
    assert_eq!(digest_bytes, &REAL_IMAGE[REAL_IMAGE_ALIGNED..]);
}

#[test]
fn real_image_streaming_matches_bulk() {
    assert_matches_validate_image(REAL_IMAGE, "真实镜像");
    for chunk_size in [1usize, 13, 4096, REAL_IMAGE_LEN] {
        let mut validator = ImageValidator::new(OTA_IMAGE_MAX_BYTES);
        for chunk in REAL_IMAGE.chunks(chunk_size) {
            validator.update(chunk).expect("真实镜像分片不应报错");
        }
        let info = validator.finish().expect("流式校验应通过");
        assert_eq!(info.segment_count, 5);
        assert_eq!(info.entry_addr, 0x4201_0072);
        assert_eq!(info.length as usize, REAL_IMAGE_LEN);
    }
}

#[test]
fn real_image_single_byte_tampering_is_rejected() {
    let offsets = [
        0,          // magic
        1,          // segment_count
        7,          // entry_addr
        20,         // 镜像头保留区（只入 SHA-256）
        24,         // 段 0 段头
        32,         // 段 0 数据
        100,        // 段 0 数据
        10_752,     // 段 1 段头
        139_679,    // 最后一个段数据字节（入校验和）
        139_680,    // 对齐填充（只入 SHA-256）
        139_694,    // 对齐填充
        139_695,    // 校验字节
        139_696,    // SHA-256 首字节
        139_727,    // SHA-256 末字节
    ];
    for offset in offsets {
        let mut image = REAL_IMAGE.to_vec();
        image[offset] ^= 0x01;
        assert!(
            validate_image(&image).is_err(),
            "偏移 {offset} 的单字节篡改未被发现"
        );
        assert_matches_validate_image(&image, &format!("真实镜像篡改 @{offset}"));
    }
}

#[test]
fn real_image_tampering_uses_expected_check() {
    // 镜像头/段头不在校验和内 ⇒ 只有 SHA-256 能发现
    let mut header = REAL_IMAGE.to_vec();
    header[20] ^= 0x01;
    assert_eq!(validate_image(&header), Err(ImageError::BadHash));

    let mut segment_header = REAL_IMAGE.to_vec();
    segment_header[25] ^= 0x01;
    assert_eq!(validate_image(&segment_header), Err(ImageError::BadHash));

    // 段数据与校验字节在校验和内
    let mut data = REAL_IMAGE.to_vec();
    data[139_679] ^= 0x01;
    assert_eq!(validate_image(&data), Err(ImageError::BadChecksum));

    let mut checksum = REAL_IMAGE.to_vec();
    checksum[REAL_IMAGE_ALIGNED - 1] ^= 0x01;
    assert_eq!(validate_image(&checksum), Err(ImageError::BadChecksum));

    // 摘要区
    let mut digest = REAL_IMAGE.to_vec();
    digest[139_700] ^= 0x80;
    assert_eq!(validate_image(&digest), Err(ImageError::BadHash));

    // magic
    let mut magic = REAL_IMAGE.to_vec();
    magic[0] = 0x00;
    assert_eq!(validate_image(&magic), Err(ImageError::BadMagic));

    // 段数（5 → 0 / 17）
    let mut count = REAL_IMAGE.to_vec();
    count[1] = 0;
    assert_eq!(validate_image(&count), Err(ImageError::BadSegmentCount));
    let mut count = REAL_IMAGE.to_vec();
    count[1] = 17;
    assert_eq!(validate_image(&count), Err(ImageError::BadSegmentCount));

    // 入口地址为 0
    let mut entry = REAL_IMAGE.to_vec();
    entry[4..8].copy_from_slice(&0u32.to_le_bytes());
    assert_eq!(validate_image(&entry), Err(ImageError::BadEntry));
}

#[test]
fn real_image_truncation_is_rejected() {
    let lengths = [
        0usize, 1, 23, 24, 30, 10_759, 139_679, 139_680, 139_694, 139_695, 139_696, 139_727,
    ];
    for length in lengths {
        let truncated = &REAL_IMAGE[..length];
        assert!(
            validate_image(truncated).is_err(),
            "截断到 {length} 字节未被发现"
        );
        assert_matches_validate_image(truncated, &format!("真实镜像截断 @{length}"));
    }
}

#[test]
fn real_image_truncation_error_kinds() {
    // 头没读全
    assert_eq!(validate_image(&REAL_IMAGE[..23]), Err(ImageError::TooShort));
    // 段数据没读完
    assert_eq!(
        validate_image(&REAL_IMAGE[..139_679]),
        Err(ImageError::SegmentOverrun)
    );
    // 校验字节还没到
    assert_eq!(validate_image(&REAL_IMAGE[..139_695]), Err(ImageError::TooShort));
    // 摘要不全
    assert_eq!(validate_image(&REAL_IMAGE[..139_727]), Err(ImageError::TooShort));

    // 校验字节错 + 摘要缺失 ⇒ 校验和优先
    let mut image = REAL_IMAGE[..REAL_IMAGE_ALIGNED].to_vec();
    image[REAL_IMAGE_ALIGNED - 1] ^= 0x01;
    assert_eq!(validate_image(&image), Err(ImageError::BadChecksum));
    assert_matches_validate_image(&image, "校验字节错且摘要缺失");
}

#[test]
fn real_image_with_trailing_partition_padding_is_accepted() {
    let mut padded = REAL_IMAGE.to_vec();
    padded.extend_from_slice(&[0xFFu8; 1024]);
    assert_eq!(
        validate_image(&padded).map(|info| info.length as usize),
        Ok(REAL_IMAGE_LEN)
    );
    assert_matches_validate_image(&padded, "尾部填充");
}

#[test]
fn real_image_streaming_respects_max_len() {
    let mut validator = ImageValidator::new(REAL_IMAGE_LEN as u32);
    for chunk in REAL_IMAGE.chunks(4096) {
        let _ = validator.update(chunk);
    }
    assert_eq!(
        validator.finish().map(|info| info.length as usize),
        Ok(REAL_IMAGE_LEN)
    );

    let mut validator = ImageValidator::new(REAL_IMAGE_LEN as u32 - 1);
    let mut error = None;
    for chunk in REAL_IMAGE.chunks(4096) {
        if let Err(failure) = validator.update(chunk) {
            error = Some(failure);
            break;
        }
    }
    assert_eq!(error, Some(ImageError::TooLong));
    assert_eq!(validator.finish(), Err(ImageError::TooLong));
}

// ---------------------------------------------------------------- 合成镜像

#[test]
fn valid_synthetic_image_is_accepted() {
    let image = sample_image();
    let info = validate_image(&image).expect("合成镜像应合法");
    assert_eq!(info.segment_count, 1);
    assert_eq!(info.entry_addr, 0x4038_0000);
    assert_eq!(info.length as usize, image.len());
    assert_eq!(image.len(), 80);
    assert_eq!(image[sample_checksum_offset()], image_checksum(&image));
    assert_matches_validate_image(&image, "合成样例镜像");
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
    assert_matches_validate_image(&image, "两段镜像");

    // 段数据长度非 4 字节对齐（5 字节 → 补齐到 8，data_len 记补齐后长度）
    let padded = build_image(&[(0x003F_4000, &[7u8; 5])], 0x4038_0000);
    assert_eq!(validate_image(&padded).map(|info| info.length as usize), Ok(padded.len()));

    // 零长度段
    let empty_segment = build_image(&[(0x003F_4000, &[]), (0x3FC8_0000, &[1, 2, 3, 4])], 0x4038_0000);
    assert!(validate_image(&empty_segment).is_ok());
    assert_matches_validate_image(&empty_segment, "含空段镜像");
}

#[test]
fn checksum_ignores_image_and_segment_headers() {
    let mut image = sample_image();
    image[20] ^= 0x01; // 镜像头保留区
    image[25] ^= 0x01; // 段头 load_addr 低字节
    // 只重算 SHA-256，不动校验字节：仍应通过 ⇒ 证明头与段头不在校验和内
    let aligned = sample_hash_offset();
    let mut hasher = Sha256::new();
    hasher.update(&image[..aligned]);
    let digest = hasher.finalize();
    image[aligned..].copy_from_slice(digest.as_ref());
    let info = validate_image(&image).expect("头与段头不参与校验和");
    assert_eq!(info.length as usize, image.len());
    assert_matches_validate_image(&image, "头改动但重算 SHA");
}

#[test]
fn rejects_short_images() {
    assert_eq!(validate_image(&[]), Err(ImageError::TooShort));
    assert_eq!(validate_image(&[0xE9]), Err(ImageError::TooShort));
    assert_eq!(validate_image(&vec![0xE9; 23]), Err(ImageError::TooShort));
    assert_eq!(validate_image(&vec![0x00; 23]), Err(ImageError::TooShort));
    for length in [0usize, 1, 5, 23] {
        assert_matches_validate_image(&vec![0xE9; length], "过短镜像");
    }
}

#[test]
fn rejects_oversized_images() {
    let oversized = vec![0u8; OTA_IMAGE_MAX_BYTES as usize + 1];
    assert_eq!(validate_image(&oversized), Err(ImageError::TooLong));
    assert_eq!(OTA_IMAGE_MAX_BYTES, 1_966_080);

    // 流式版本用同一个上限：合法镜像恰好放得下
    let mut validator = ImageValidator::new(OTA_IMAGE_MAX_BYTES);
    for chunk in REAL_IMAGE.chunks(64 * 1024) {
        assert_eq!(validator.update(chunk), Ok(()));
    }
    assert_eq!(validator.received(), REAL_IMAGE_LEN as u32);

    // 上限不够时以 TooLong 拒绝（真实镜像 139,728 > 139,727）
    let mut too_small = ImageValidator::new(REAL_IMAGE_LEN as u32 - 1);
    let mut error = None;
    for chunk in REAL_IMAGE.chunks(64 * 1024) {
        if let Err(failure) = too_small.update(chunk) {
            error = Some(failure);
            break;
        }
    }
    assert_eq!(error, Some(ImageError::TooLong));
    assert_eq!(too_small.finish(), Err(ImageError::TooLong));

    // 小块上限
    let mut small = ImageValidator::new(16);
    assert_eq!(small.update(&[0u8; 16]), Ok(()));
    assert_eq!(small.update(&[0u8]), Err(ImageError::TooLong));
    assert_eq!(small.finish(), Err(ImageError::TooLong));
}

#[test]
fn rejects_bad_magic() {
    let mut image = sample_image();
    image[0] = 0x00;
    assert_eq!(validate_image(&image), Err(ImageError::BadMagic));
    let mut image = sample_image();
    image[0] = 0xE8;
    assert_eq!(validate_image(&image), Err(ImageError::BadMagic));
    assert_matches_validate_image(&image, "坏 magic");
}

#[test]
fn rejects_bad_segment_count() {
    let mut image = vec![0u8; 64];
    image[0] = 0xE9;
    image[1] = 0;
    image[4..8].copy_from_slice(&0x4038_0000u32.to_le_bytes());
    assert_eq!(validate_image(&image), Err(ImageError::BadSegmentCount));
    assert_matches_validate_image(&image, "段数为 0");

    image[1] = 17;
    assert_eq!(validate_image(&image), Err(ImageError::BadSegmentCount));
    assert_matches_validate_image(&image, "段数 17");
}

#[test]
fn rejects_bad_entry() {
    let image = build_image(&[(0x003F_4000, &[1, 2, 3, 4])], 0);
    assert_eq!(validate_image(&image), Err(ImageError::BadEntry));
    assert_matches_validate_image(&image, "入口为 0");
}

#[test]
fn rejects_segment_overrun() {
    // 段声明数据长度远超缓冲区
    let mut image = sample_image();
    image[28..32].copy_from_slice(&0x00FF_FFFFu32.to_le_bytes());
    assert_eq!(validate_image(&image), Err(ImageError::SegmentOverrun));
    assert_matches_validate_image(&image, "段越界");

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
    assert_matches_validate_image(&image, "段头越界");
}

#[test]
fn rejects_bad_checksum_or_hash() {
    // 段数据字节 → 校验和
    let mut image = sample_image();
    image[33] ^= 0x01;
    assert_eq!(validate_image(&image), Err(ImageError::BadChecksum));
    assert_matches_validate_image(&image, "段数据篡改");

    // 校验字节本身
    let mut image = sample_image();
    image[sample_checksum_offset()] ^= 0x55;
    assert_eq!(validate_image(&image), Err(ImageError::BadChecksum));
    assert_matches_validate_image(&image, "校验字节篡改");

    // 对齐填充 → 只破坏 SHA-256
    let mut image = sample_image();
    image[41] ^= 0x01;
    assert_eq!(validate_image(&image), Err(ImageError::BadHash));
    assert_matches_validate_image(&image, "填充篡改");

    // 摘要自身
    let hash_offset = sample_hash_offset();
    let mut image = sample_image();
    image[hash_offset + 31] ^= 0x80;
    assert_eq!(validate_image(&image), Err(ImageError::BadHash));
    assert_matches_validate_image(&image, "摘要篡改");

    // 截断到摘要中间
    let mut image = sample_image();
    image.truncate(hash_offset + 16);
    assert_eq!(validate_image(&image), Err(ImageError::TooShort));
    assert_matches_validate_image(&image, "摘要截断");
}

#[test]
fn streaming_validator_is_chunk_size_independent() {
    let image = sample_image();
    for chunk_size in [1usize, 2, 3, 13, 19, 64, 79, 80, 1000] {
        let mut validator = ImageValidator::new(OTA_IMAGE_MAX_BYTES);
        for chunk in image.chunks(chunk_size) {
            validator.update(chunk).expect("合法镜像不应报错");
        }
        let info = validator.finish().expect("合法镜像应通过");
        assert_eq!(info.length as usize, image.len());
    }

    // 空 update 是合法的
    let mut validator = ImageValidator::new(OTA_IMAGE_MAX_BYTES);
    assert_eq!(validator.update(&[]), Ok(()));
    assert_eq!(validator.received(), 0);
}

#[test]
fn streaming_error_is_sticky() {
    let mut image = sample_image();
    image[0] = 0x00;
    let mut validator = ImageValidator::new(OTA_IMAGE_MAX_BYTES);
    assert_eq!(validator.update(&image), Err(ImageError::BadMagic));
    assert_eq!(validator.update(&[0u8; 4]), Err(ImageError::BadMagic));
    assert_eq!(validator.finish(), Err(ImageError::BadMagic));
}

// ---------------------------------------------------------------- 上传令牌

#[test]
fn verify_is_read_only() {
    let mut token = UploadToken::new();
    // 未授权
    assert_eq!(
        token.verify("00000000000000000000000000000000", 0),
        Err(TokenError::NotAuthorized)
    );

    token.authorize([0x0Au8; 16], 100);
    let value = "0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a";
    assert_eq!(token.verify(value, 100), Ok(()));
    assert_eq!(token.hex().as_str(), value);
    assert!(token.is_active(100));

    // 连续两次 verify 之后 consume 仍成功 ⇒ verify 不置 used、不改值
    assert_eq!(token.verify(value, 100), Ok(()));
    assert_eq!(token.verify(value, 100), Ok(()));
    assert_eq!(token.hex().as_str(), value);
    assert!(token.is_active(100));
    assert_eq!(token.consume(value, 100), Ok(()));

    // 核销之后 verify 与 consume 一致地报 AlreadyUsed
    assert_eq!(token.verify(value, 100), Err(TokenError::AlreadyUsed));
    assert_eq!(token.consume(value, 100), Err(TokenError::AlreadyUsed));
}

#[test]
fn verify_error_taxonomy_matches_consume() {
    let mut token = UploadToken::new();
    token.authorize([0xABu8; 16], 0);
    let lower = "abababababababababababababababab";
    let upper = "ABABABABABABABABABABABABABABABAB";

    // 大小写归一化
    assert_eq!(token.verify(lower, 0), Ok(()));
    assert_eq!(token.verify(upper, 0), Ok(()));

    // 值不符
    assert_eq!(
        token.verify("bbababababababababababababababab", 0),
        Err(TokenError::Mismatch)
    );
    // 非 16 进制
    assert_eq!(
        token.verify("abababababababababababababababag", 0),
        Err(TokenError::Mismatch)
    );
    assert_eq!(token.verify("abab abababababababababababababab", 0), Err(TokenError::Mismatch));
    // 长度不符（空、过短、超长）
    assert_eq!(token.verify("", 0), Err(TokenError::Mismatch));
    assert_eq!(token.verify("abab", 0), Err(TokenError::Mismatch));
    assert_eq!(
        token.verify("abababababababababababababababa", 0),
        Err(TokenError::Mismatch)
    );
    assert_eq!(
        token.verify("abababababababababababababababababababababababababababababababab", 0),
        Err(TokenError::Mismatch)
    );

    // 过期边界：TTL-1 仍有效，TTL 起报 Expired（且 verify 不因比较失败而改变状态）
    assert_eq!(token.verify(lower, TOKEN_TTL_SECS - 1), Ok(()));
    assert!(token.is_active(TOKEN_TTL_SECS - 1));
    assert_eq!(token.verify(lower, TOKEN_TTL_SECS), Err(TokenError::Expired));
    assert_eq!(token.consume(lower, TOKEN_TTL_SECS), Err(TokenError::Expired));

    // 已使用：未过期时报 AlreadyUsed
    let mut used = UploadToken::new();
    used.authorize([0xCDu8; 16], 0);
    let value = "cdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcd";
    assert_eq!(used.verify(value, 0), Ok(()));
    assert_eq!(used.consume(value, 0), Ok(()));
    assert_eq!(used.verify(value, 0), Err(TokenError::AlreadyUsed));
    // 判定顺序与 consume 一致：过期优先于已使用
    assert_eq!(used.verify(value, TOKEN_TTL_SECS), Err(TokenError::Expired));
    assert_eq!(used.consume(value, TOKEN_TTL_SECS), Err(TokenError::Expired));

    // 重新授权后 verify 恢复
    used.authorize([0x01u8; 16], 500);
    assert_eq!(
        used.verify("01010101010101010101010101010101", 500),
        Ok(())
    );
    assert_eq!(
        used.verify("01010101010101010101010101010101", 500 + TOKEN_TTL_SECS),
        Err(TokenError::Expired)
    );
}

#[test]
fn consume_and_verify_agree_on_every_case() {
    // 同一时刻对同一输入，verify 与 consume 的判定（除状态变化外）必须一致。
    let cases: [&str; 6] = [
        "abababababababababababababababab",
        "ABABABABABABABABABABABABABABABAB",
        "abababababababababababababababab",
        "abababababababababababababababag",
        "",
        "abab",
    ];
    for presented in cases {
        let mut token = UploadToken::new();
        token.authorize([0xABu8; 16], 0);
        let verified = token.verify(presented, 0);
        let consumed = token.consume(presented, 0);
        assert_eq!(verified, consumed, "输入 {presented:?} 判定不一致");
        // 失败的 consume 不应改变状态
        if consumed.is_err() {
            assert!(token.is_active(0), "失败的 consume 改变了状态");
        }
    }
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
    // 过期前一刻仍可核销（只要还没被用过）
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

#[test]
fn hotspot_proof_matches_android_vector_without_consuming_the_token() {
    let nonce = "0123456789abcdef0123456789abcdef";
    let mut token = UploadToken::new();
    assert_eq!(token.hotspot_proof(nonce, 11), None);
    token.authorize([0x42; 16], 10);
    let proof = token.hotspot_proof(nonce, 11).unwrap();
    let hex: String = proof.iter().map(|byte| format!("{byte:02x}")).collect();
    assert_eq!(
        hex,
        "37ab0b2d61eae0a572536434cb836f086308b11da35dce927002cb8a79dd909f"
    );
    assert_ne!(
        token.hotspot_proof("00000000000000000000000000000000", 11),
        Some(proof)
    );
    assert_eq!(token.hotspot_proof("not-a-nonce", 11), None);
    assert_eq!(token.hotspot_proof("0123456789ABCDEF0123456789ABCDEF", 11), None);
    assert_eq!(token.hotspot_proof(nonce, 10 + TOKEN_TTL_SECS), None);
    let bearer = token.hex();
    assert_eq!(token.consume(&bearer, 11), Ok(()));
    assert_eq!(token.hotspot_proof(nonce, 12), None);
}
