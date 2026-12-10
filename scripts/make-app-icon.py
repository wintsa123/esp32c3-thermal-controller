#!/usr/bin/env python3
"""从 mobile/web/icon.svg 生成 Android 和 iOS 的启动图标。

依赖（在虚拟环境安装）：python -m pip install resvg-py==0.5.0 Pillow
生成：python scripts/make-app-icon.py [--platform android|ios]
校验：python scripts/make-app-icon.py --check
"""

from __future__ import annotations

import argparse
import json
import math
from copy import deepcopy
from io import BytesIO
from pathlib import Path
from xml.etree import ElementTree as ET

try:
    from PIL import Image
    from resvg_py import svg_to_bytes
except ImportError as error:
    raise SystemExit("需要 resvg-py==0.5.0 和 Pillow，请在虚拟环境安装。") from error

ROOT = Path(__file__).resolve().parents[1]
SVG = ROOT / "mobile/web/icon.svg"
ANDROID_RES = ROOT / "mobile/android/app/src/main/res"
IOS_CATALOG = ROOT / "mobile/ios/ThermoControl/Assets.xcassets"
SVG_NS = "http://www.w3.org/2000/svg"
ANDROID_NS = "http://schemas.android.com/apk/res/android"
AAPT_NS = "http://schemas.android.com/aapt"
VIEWPORT = 108
CENTER = 54
ADAPTIVE_SCALE = 0.755
SAFE_RADIUS = 33
DENSITIES = {"mdpi": 48, "hdpi": 72, "xhdpi": 96, "xxhdpi": 144, "xxxhdpi": 192}
LAUNCHERS = {"ic_launcher": "tile", "ic_launcher_round": "round"}
ET.register_namespace("", SVG_NS)
ET.register_namespace("android", ANDROID_NS)
ET.register_namespace("aapt", AAPT_NS)


def svg_tag(name: str) -> str:
    return f"{{{SVG_NS}}}{name}"


def by_id(root: ET.Element, name: str) -> ET.Element:
    element = root.find(f".//*[@id='{name}']")
    if element is None:
        raise ValueError(f"{SVG.name} 缺少 #{name}")
    return element


def android_attrs(**attrs: str) -> dict[str, str]:
    return {f"{{{ANDROID_NS}}}{key}": value for key, value in attrs.items()}


def android_xml(root: ET.Element) -> bytes:
    ET.indent(root, space="    ")
    return (
        b'<?xml version="1.0" encoding="utf-8"?>\n'
        + "<!-- 由 scripts/make-app-icon.py 根据 mobile/web/icon.svg 生成。 -->\n".encode()
        + ET.tostring(root, encoding="utf-8") + b"\n"
    )


def add_android_path(parent: ET.Element, path: ET.Element, source: ET.Element, mono: bool) -> None:
    # 共用 SVG 路径和渐变；只接受此处可无损转换的 SVG 子集。
    style = {"stroke-width": "strokeWidth", "stroke-linecap": "strokeLineCap", "stroke-linejoin": "strokeLineJoin"}
    if path.tag != svg_tag("path") or path.attrib.keys() - {"id", "d", "fill", "stroke", *style}:
        raise ValueError(f"Android 矢量图标不支持该 SVG 元素：{ET.tostring(path, encoding='unicode')}")
    attrs = {"pathData": path.attrib["d"]}
    attrs.update({target: path.attrib[key] for key, target in style.items() if key in path.attrib})
    layer = ET.SubElement(parent, "path", android_attrs(**attrs))
    for paint, default in (("fill", "#000000"), ("stroke", "none")):
        value = path.get(paint, default)
        attribute = f"{paint}Color"
        if value == "none":
            if paint == "fill":
                layer.attrib.update(android_attrs(fillColor="#00000000"))
        elif mono or value.startswith("#"):
            layer.attrib.update(android_attrs(**{attribute: "#FFFFFF" if mono else value}))
        elif value.startswith("url(#") and value.endswith(")"):
            gradient = by_id(source, value[5:-1])
            if gradient.tag != svg_tag("linearGradient") or gradient.get("gradientUnits") != "userSpaceOnUse":
                raise ValueError(f"{value} 必须是使用画布坐标的线性渐变")
            inline = ET.SubElement(layer, f"{{{AAPT_NS}}}attr", {"name": f"android:{attribute}"})
            dest = ET.SubElement(inline, "gradient", android_attrs(
                type="linear", startX=gradient.attrib["x1"], startY=gradient.attrib["y1"],
                endX=gradient.attrib["x2"], endY=gradient.attrib["y2"],
            ))
            for stop in gradient:
                ET.SubElement(dest, "item", android_attrs(color=stop.attrib["stop-color"], offset=stop.attrib["offset"]))
        else:
            raise ValueError(f"Android 矢量图标不支持该颜色：{value}")


def android_vector(source: ET.Element, *, background: bool = False, mono: bool = False) -> bytes:
    side = str(VIEWPORT)
    vector = ET.Element("vector", android_attrs(width=f"{side}dp", height=f"{side}dp", viewportWidth=side, viewportHeight=side))
    if background:
        add_android_path(vector, by_id(source, "background"), source, mono=False)
    else:
        origin, scale = str(CENTER), str(ADAPTIVE_SCALE)
        group = ET.SubElement(vector, "group", android_attrs(pivotX=origin, pivotY=origin, scaleX=scale, scaleY=scale))
        for path in by_id(source, "mark"):
            add_android_path(group, path, source, mono)
    return android_xml(vector)


def adaptive_xml(themed: bool) -> bytes:
    root = ET.Element("adaptive-icon")
    layers = ["background", "foreground"]
    if themed:
        layers.append("monochrome")
    for layer in layers:
        ET.SubElement(root, layer, android_attrs(drawable=f"@drawable/ic_launcher_{layer}"))
    return android_xml(root)


def render(root: ET.Element, size: int) -> bytes:
    return svg_to_bytes(svg_string=ET.tostring(root, encoding="unicode"), width=size, height=size, skip_system_fonts=True)


def raster_variant(source: ET.Element, shape: str) -> ET.Element:
    root = deepcopy(source)
    tile = by_id(root, "tile")
    rim = by_id(tile, "rim")
    if shape == "square":
        # iOS 由系统应用圆角；交给资产目录的原图必须铺满且无透明通道。
        tile.attrib.pop("clip-path")
        tile.remove(rim)
    elif shape == "round":
        mask = by_id(root, "tile-mask")
        mask.clear()
        mask.set("id", "tile-mask")
        origin = {"cx": str(CENTER), "cy": str(CENTER)}
        ET.SubElement(mask, svg_tag("circle"), {**origin, "r": str(CENTER)})
        rim.tag = svg_tag("circle")
        for key in ("x", "y", "width", "height", "rx"):
            rim.attrib.pop(key)
        rim.attrib.update(origin, r=str(CENTER - float(rim.attrib["stroke-width"]) / 2))
    return root


def validate_safe_zone(source: ET.Element) -> None:
    # 只渲染缩放后的前景，测量非透明像素到中心的最大距离（含笔画）。
    root = ET.Element(svg_tag("svg"), {"viewBox": source.attrib["viewBox"]})
    root.append(deepcopy(source.find(svg_tag("defs"))))
    mark = deepcopy(by_id(source, "mark"))
    mark.set("transform", f"translate({CENTER} {CENTER}) scale({ADAPTIVE_SCALE}) translate(-{CENTER} -{CENTER})")
    root.append(mark)
    oversample = 8
    size = VIEWPORT * oversample
    with Image.open(BytesIO(render(root, size))) as image:
        alpha = image.convert("RGBA").getchannel("A")
    bounds = alpha.getbbox()
    if bounds is None:
        raise ValueError("Android 图标前景为空")
    x0, y0, x1, y1 = bounds
    center = size / 2 - 0.5
    pixels = alpha.load()
    reach = max(
        (x - center) ** 2 + (y - center) ** 2
        for y in range(y0, y1) for x in range(x0, x1) if pixels[x, y]
    )
    radius = (math.sqrt(reach) + math.sqrt(0.5)) / oversample
    if radius > SAFE_RADIUS:
        raise ValueError(f"Android 前景超出圆形安全区：{radius:.2f}dp > {SAFE_RADIUS}dp")
    print(f"Android 前景最大半径：{radius:.2f}dp / {SAFE_RADIUS}dp")


def android_assets(source: ET.Element):
    validate_safe_zone(source)
    for layer in ("background", "foreground", "monochrome"):
        yield ANDROID_RES / f"drawable/ic_launcher_{layer}.xml", android_vector(
            source, background=layer == "background", mono=layer == "monochrome",
        )
    for name, shape in LAUNCHERS.items():
        for version in (26, 33):
            yield ANDROID_RES / f"mipmap-anydpi-v{version}/{name}.xml", adaptive_xml(themed=version == 33)
        variant = raster_variant(source, shape)
        for density, size in DENSITIES.items():
            yield ANDROID_RES / f"mipmap-{density}/{name}.png", render(variant, size)


def ios_assets(source: ET.Element):
    catalog_info = {"info": {"author": "xcode", "version": 1}}
    icon = IOS_CATALOG / "AppIcon.appiconset"
    name = "AppIcon-1024.png"
    contents = {"images": [{"filename": name, "idiom": "universal", "platform": "ios", "size": "1024x1024"}], **catalog_info}
    for folder, metadata in ((IOS_CATALOG, catalog_info), (icon, contents)):
        yield folder / "Contents.json", (json.dumps(metadata, indent=2) + "\n").encode()
    with Image.open(BytesIO(render(raster_variant(source, "square"), 1024))) as image:
        rgba = image.convert("RGBA")
        if rgba.getchannel("A").getextrema() != (255, 255):
            raise ValueError("iOS AppIcon 存在透明像素")
        out = BytesIO()
        rgba.convert("RGB").save(out, "PNG", optimize=True)
        yield icon / name, out.getvalue()


def already_current(path: Path, expected: bytes) -> bool:
    if not path.is_file():
        return False
    actual = path.read_bytes()
    if actual == expected:
        return True
    if path.suffix == ".png":
        # PNG 压缩器版本不同可能产生不同字节，实际像素相同则不用重写。
        try:
            with Image.open(BytesIO(actual)) as left, Image.open(BytesIO(expected)) as right:
                return left.mode == right.mode and left.size == right.size and left.tobytes() == right.tobytes()
        except OSError:
            return False
    return False


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--platform", choices=("android", "ios"), help="只处理指定平台（默认处理两者）")
    parser.add_argument("--check", action="store_true", help="只校验，不写入文件")
    args = parser.parse_args()
    source = ET.parse(SVG).getroot()
    if source.attrib["viewBox"].split() != ["0", "0", str(VIEWPORT), str(VIEWPORT)]:
        raise SystemExit(f"{SVG.name} 必须使用 0 0 {VIEWPORT} {VIEWPORT} 画布")
    generators = {"android": android_assets, "ios": ios_assets}
    platforms = [args.platform] if args.platform else generators
    outputs = {path: data for platform in platforms for path, data in generators[platform](source)}
    stale = {path: data for path, data in outputs.items() if not already_current(path, data)}
    for path, data in stale.items():
        if not args.check:
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(data)
        print(f"{'需重新生成' if args.check else '已写入'}：{path.relative_to(ROOT)}")
    if args.check and stale:
        raise SystemExit(1)
    print(f"共核对 {len(outputs)} 个资源。")


if __name__ == "__main__":
    main()
