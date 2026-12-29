//! 在 Cargo 的 OUT_DIR 内生成程序图标和版本信息，并通过 Windows GNU 资源编译器链接到 EXE。
use std::{env, fs, path::PathBuf, process::Command};

const SIZES: &[usize] = &[16, 20, 24, 32, 40, 48, 64, 96, 128, 256];

fn pixel(size: usize, x: usize, y: usize) -> u32 {
    // 沿用托盘的 32 像素设计。小尺寸的方块对齐像素，确保中间留有清晰间隔。
    let half = size / 2;
    let gap = (size / 32).max(1);
    let edge = size / 4;
    let block = |p| (edge..half - gap).contains(&p) || (half + gap..size - edge).contains(&p);
    if block(x) && block(y) {
        return if x >= half && y < half {
            0xff34d399
        } else {
            0xfffafafa
        };
    }
    let scale = size as f32 / 32.0;
    let offset = |p: usize| (p as f32 + 0.5 - half as f32).abs() - 7.0 * scale;
    let (qx, qy) = (offset(x), offset(y));
    let distance = qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - 6.5 * scale;
    let alpha = ((0.6 - distance) / 1.1).clamp(0.0, 1.0);
    if alpha == 0.0 {
        0
    } else {
        ((alpha * 255.0) as u32) << 24 | 0x18181b
    }
}

fn icon() -> Vec<u8> {
    // ICONDIR 后是每项 16 字节的目录，宽高字段中的 0 表示 256 像素。
    let mut data = vec![0, 0, 1, 0, SIZES.len() as u8, 0];
    data.resize(6 + 16 * SIZES.len(), 0);
    for (i, &size) in SIZES.iter().enumerate() {
        let offset = data.len();
        let mask_stride = size.div_ceil(32) * 4;
        let mut mask = vec![0; size * mask_stride];
        // BITMAPINFOHEADER 的高度包含颜色和 AND 掩码两部分，均为自底向上。
        let side = size as u32;
        for word in [40, side, side * 2, (32 << 16) | 1, 0, 0, 0, 0, 0, 0] {
            data.extend(word.to_le_bytes());
        }
        for row in 0..size {
            for x in 0..size {
                let color = pixel(size, x, size - 1 - row);
                data.extend(color.to_le_bytes());
                if color >> 24 == 0 {
                    mask[row * mask_stride + x / 8] |= 0x80 >> (x % 8);
                }
            }
        }
        data.extend(mask);
        let length = (data.len() - offset) as u32;
        let start = 6 + i * 16;
        let entry = &mut data[start..start + 16];
        entry[..8].copy_from_slice(&[size as u8, size as u8, 0, 0, 1, 0, 32, 0]);
        entry[8..12].copy_from_slice(&length.to_le_bytes());
        entry[12..].copy_from_slice(&(offset as u32).to_le_bytes());
    }
    data
}

// 资源脚本只用 ASCII，避免 windres 按系统代码页解析中文。版本号与程序内展示的同取 Cargo.toml。
fn resource_script() -> String {
    let part = |name| env::var(name).unwrap().parse::<u16>().unwrap();
    let (major, minor, patch) = (
        part("CARGO_PKG_VERSION_MAJOR"),
        part("CARGO_PKG_VERSION_MINOR"),
        part("CARGO_PKG_VERSION_PATCH"),
    );
    let version = env::var("CARGO_PKG_VERSION").unwrap();
    format!(
        r#"1 ICON "PanTools.ico"
1 VERSIONINFO
FILEVERSION {major},{minor},{patch},0
PRODUCTVERSION {major},{minor},{patch},0
FILEOS 0x40004
FILETYPE 0x1
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904B0"
    BEGIN
      VALUE "FileDescription", "PanTools"
      VALUE "FileVersion", "{version}"
      VALUE "InternalName", "PanTools"
      VALUE "LegalCopyright", "GPL-3.0"
      VALUE "OriginalFilename", "PanTools.exe"
      VALUE "ProductName", "PanTools"
      VALUE "ProductVersion", "{version}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#
    )
}

fn main() {
    println!("cargo::rerun-if-changed=src/app/build.rs");
    println!("cargo::rerun-if-changed=Cargo.toml");
    println!("cargo::rerun-if-env-changed=WINDRES");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    fs::write(out.join("PanTools.ico"), icon()).unwrap();
    fs::write(out.join("PanTools.rc"), resource_script()).unwrap();
    let status = Command::new(env::var_os("WINDRES").unwrap_or_else(|| "windres".into()))
        .current_dir(&out)
        .env("TMPDIR", &out)
        .args([
            "-F",
            "pe-x86-64",
            "-O",
            "coff",
            "-i",
            "PanTools.rc",
            "-o",
            "PanTools-icon.o",
        ])
        .status()
        .expect("需要 GNU windres，请检查 PATH 或设置 WINDRES 指向资源编译器");
    assert!(status.success(), "编译 PanTools 程序资源失败");
    println!(
        "cargo::rustc-link-arg={}",
        out.join("PanTools-icon.o").display()
    );
}
