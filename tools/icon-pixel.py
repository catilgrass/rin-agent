#!/usr/bin/env python3
"""Generate res/icon-pixel.ico from res/icon-pixel.png."""

from __future__ import annotations

import os
import struct
import sys
import zlib
from pathlib import Path

SIZES = (16, 32, 48, 64, 128, 256)
PNG_SIGNATURE = b"\x89PNG\r\n\x1a\n"


def paeth(a: int, b: int, c: int) -> int:
    p = a + b - c
    pa = abs(p - a)
    pb = abs(p - b)
    pc = abs(p - c)
    if pa <= pb and pa <= pc:
        return a
    if pb <= pc:
        return b
    return c


def read_png(path: Path) -> tuple[int, int, bytearray]:
    data = path.read_bytes()
    if data[:8] != PNG_SIGNATURE:
        raise ValueError(f"{path} is not a PNG file")

    pos = 8
    idat = bytearray()
    palette: bytes | None = None
    transparency: bytes | None = None
    width = height = bit_depth = color_type = 0

    while pos < len(data):
        if pos + 8 > len(data):
            raise ValueError(f"{path} has a truncated chunk header")
        length = struct.unpack(">I", data[pos : pos + 4])[0]
        chunk_type = data[pos + 4 : pos + 8]
        payload_start = pos + 8
        payload_end = payload_start + length
        if payload_end + 4 > len(data):
            raise ValueError(f"{path} has a truncated {chunk_type!r} chunk")
        payload = data[payload_start:payload_end]
        stored_crc = struct.unpack(">I", data[payload_end : payload_end + 4])[0]
        actual_crc = zlib.crc32(chunk_type + payload) & 0xFFFFFFFF
        if stored_crc != actual_crc:
            raise ValueError(f"{path} has a bad CRC in {chunk_type!r}")
        pos = payload_end + 4

        if chunk_type == b"IHDR":
            (
                width,
                height,
                bit_depth,
                color_type,
                compression,
                filter_method,
                interlace,
            ) = struct.unpack(">IIBBBBB", payload)
            if compression != 0 or filter_method != 0:
                raise ValueError(f"{path} uses an unsupported PNG compression or filter")
            if interlace != 0:
                raise ValueError(f"{path} uses interlaced PNG data, which is unsupported")
        elif chunk_type == b"PLTE":
            palette = payload
        elif chunk_type == b"tRNS":
            transparency = payload
        elif chunk_type == b"IDAT":
            idat.extend(payload)
        elif chunk_type == b"IEND":
            break

    if width <= 0 or height <= 0:
        raise ValueError(f"{path} is missing a valid IHDR chunk")
    if bit_depth != 8:
        raise ValueError(f"{path} uses bit depth {bit_depth}, only 8 is supported")
    channels = {0: 1, 2: 3, 3: 1, 4: 2, 6: 4}.get(color_type)
    if channels is None:
        raise ValueError(f"{path} uses unsupported color type {color_type}")
    if color_type == 3 and palette is None:
        raise ValueError(f"{path} uses a palette without a PLTE chunk")

    raw = zlib.decompress(bytes(idat))
    stride = width * channels
    expected = (stride + 1) * height
    if len(raw) != expected:
        raise ValueError(f"{path} has unexpected decoded size {len(raw)} instead of {expected}")

    pixels = bytearray()
    previous = bytearray(stride)
    offset = 0
    for _ in range(height):
        filter_type = raw[offset]
        offset += 1
        line = bytearray(raw[offset : offset + stride])
        offset += stride
        if filter_type == 1:
            for i in range(stride):
                left = line[i - channels] if i >= channels else 0
                line[i] = (line[i] + left) & 0xFF
        elif filter_type == 2:
            for i in range(stride):
                line[i] = (line[i] + previous[i]) & 0xFF
        elif filter_type == 3:
            for i in range(stride):
                left = line[i - channels] if i >= channels else 0
                line[i] = (line[i] + ((left + previous[i]) // 2)) & 0xFF
        elif filter_type == 4:
            for i in range(stride):
                left = line[i - channels] if i >= channels else 0
                upper_left = previous[i - channels] if i >= channels else 0
                line[i] = (line[i] + paeth(left, previous[i], upper_left)) & 0xFF
        elif filter_type != 0:
            raise ValueError(f"{path} uses unsupported PNG filter {filter_type}")
        pixels.extend(line)
        previous = line

    rgba = bytearray(width * height * 4)
    for index in range(width * height):
        if color_type == 6:
            rgba[index * 4 : index * 4 + 4] = pixels[index * 4 : index * 4 + 4]
        elif color_type == 2:
            rgba[index * 4 : index * 4 + 3] = pixels[index * 3 : index * 3 + 3]
            rgba[index * 4 + 3] = 255
        elif color_type == 4:
            gray = pixels[index * 2]
            rgba[index * 4 : index * 4 + 4] = bytes((gray, gray, gray, pixels[index * 2 + 1]))
        elif color_type == 0:
            gray = pixels[index]
            rgba[index * 4 : index * 4 + 4] = bytes((gray, gray, gray, 255))
        else:
            palette_index = pixels[index]
            if palette_index * 3 + 3 > len(palette or b""):
                raise ValueError(f"{path} has an out-of-range palette index")
            rgb = (palette or b"")[palette_index * 3 : palette_index * 3 + 3]
            alpha = 255
            if transparency is not None and palette_index < len(transparency):
                alpha = transparency[palette_index]
            rgba[index * 4 : index * 4 + 4] = bytes((rgb[0], rgb[1], rgb[2], alpha))

    return width, height, rgba


def scale_nearest(rgba: bytearray, source_w: int, source_h: int, target_w: int, target_h: int) -> bytearray:
    result = bytearray(target_w * target_h * 4)
    x_map = [min(source_w - 1, x * source_w // target_w) for x in range(target_w)]
    for y in range(target_h):
        source_y = min(source_h - 1, y * source_h // target_h)
        source_row = source_y * source_w * 4
        target_row = y * target_w * 4
        for x, source_x in enumerate(x_map):
            source_index = source_row + source_x * 4
            target_index = target_row + x * 4
            result[target_index : target_index + 4] = rgba[source_index : source_index + 4]
    return result


def scale_bilinear(rgba: bytearray, source_w: int, source_h: int, target_w: int, target_h: int) -> bytearray:
    result = bytearray(target_w * target_h * 4)
    for y in range(target_h):
        source_y = (y + 0.5) * source_h / target_h - 0.5
        if source_y < 0.0:
            source_y = 0.0
        elif source_y > source_h - 1:
            source_y = float(source_h - 1)
        y0 = int(source_y)
        y1 = min(y0 + 1, source_h - 1)
        ty = source_y - y0
        for x in range(target_w):
            source_x = (x + 0.5) * source_w / target_w - 0.5
            if source_x < 0.0:
                source_x = 0.0
            elif source_x > source_w - 1:
                source_x = float(source_w - 1)
            x0 = int(source_x)
            x1 = min(x0 + 1, source_w - 1)
            tx = source_x - x0

            i00 = (y0 * source_w + x0) * 4
            i10 = (y0 * source_w + x1) * 4
            i01 = (y1 * source_w + x0) * 4
            i11 = (y1 * source_w + x1) * 4
            w00 = (1.0 - tx) * (1.0 - ty)
            w10 = tx * (1.0 - ty)
            w01 = (1.0 - tx) * ty
            w11 = tx * ty

            a00 = rgba[i00 + 3]
            a10 = rgba[i10 + 3]
            a01 = rgba[i01 + 3]
            a11 = rgba[i11 + 3]
            alpha = a00 * w00 + a10 * w10 + a01 * w01 + a11 * w11
            target_index = (y * target_w + x) * 4
            if alpha <= 0.0:
                continue

            # Interpolate premultiplied color so transparent pixels cannot darken the edges.
            red = (
                rgba[i00] * a00 * w00
                + rgba[i10] * a10 * w10
                + rgba[i01] * a01 * w01
                + rgba[i11] * a11 * w11
            ) / alpha
            green = (
                rgba[i00 + 1] * a00 * w00
                + rgba[i10 + 1] * a10 * w10
                + rgba[i01 + 1] * a01 * w01
                + rgba[i11 + 1] * a11 * w11
            ) / alpha
            blue = (
                rgba[i00 + 2] * a00 * w00
                + rgba[i10 + 2] * a10 * w10
                + rgba[i01 + 2] * a01 * w01
                + rgba[i11 + 2] * a11 * w11
            ) / alpha
            result[target_index] = min(255, max(0, int(red + 0.5)))
            result[target_index + 1] = min(255, max(0, int(green + 0.5)))
            result[target_index + 2] = min(255, max(0, int(blue + 0.5)))
            result[target_index + 3] = min(255, max(0, int(alpha + 0.5)))
    return result


def png_chunk(chunk_type: bytes, payload: bytes) -> bytes:
    crc = zlib.crc32(chunk_type + payload) & 0xFFFFFFFF
    return struct.pack(">I", len(payload)) + chunk_type + payload + struct.pack(">I", crc)


def encode_png(width: int, height: int, rgba: bytearray) -> bytes:
    raw = bytearray()
    row_size = width * 4
    for y in range(height):
        raw.append(0)
        raw.extend(rgba[y * row_size : (y + 1) * row_size])
    header = struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0)
    return (
        PNG_SIGNATURE
        + png_chunk(b"IHDR", header)
        + png_chunk(b"IDAT", zlib.compress(bytes(raw), 9))
        + png_chunk(b"IEND", b"")
    )


def encode_bmp_frame(width: int, height: int, rgba: bytearray) -> bytes:
    header = struct.pack("<IiiHHIIiiII", 40, width, height * 2, 1, 32, 0, 0, 0, 0, 0, 0)
    color_data = bytearray(width * height * 4)
    mask_stride = ((width + 31) // 32) * 4
    mask_data = bytearray(mask_stride * height)

    for y in range(height):
        source_y = height - 1 - y
        source_row = source_y * width * 4
        target_row = y * width * 4
        mask_row = y * mask_stride
        for x in range(width):
            source_index = source_row + x * 4
            target_index = target_row + x * 4
            red, green, blue, alpha = rgba[source_index : source_index + 4]
            color_data[target_index] = blue
            color_data[target_index + 1] = green
            color_data[target_index + 2] = red
            color_data[target_index + 3] = alpha
            if alpha < 128:
                mask_data[mask_row + x // 8] |= 1 << (7 - (x % 8))

    return header + bytes(color_data) + bytes(mask_data)


def build_ico(frames: list[tuple[int, bytes]]) -> bytes:
    header = struct.pack("<HHH", 0, 1, len(frames))
    offset = 6 + 16 * len(frames)
    entries = bytearray()
    images = bytearray()
    for size, image in frames:
        dimension = 0 if size == 256 else size
        entries.extend(
            struct.pack("<BBBBHHII", dimension, dimension, 0, 0, 1, 32, len(image), offset)
        )
        offset += len(image)
        images.extend(image)
    return header + bytes(entries) + bytes(images)


def build_icon(source: Path) -> bytes:
    source_width, source_height, rgba = read_png(source)
    frames: list[tuple[int, bytes]] = []
    for size in SIZES:
        if (
            size >= source_width
            and size >= source_height
            and size % source_width == 0
            and size % source_height == 0
        ):
            scaled = scale_nearest(rgba, source_width, source_height, size, size)
        else:
            scaled = scale_bilinear(rgba, source_width, source_height, size, size)
        image = encode_png(size, size, scaled) if size == 256 else encode_bmp_frame(size, size, scaled)
        frames.append((size, image))
    return build_ico(frames)


def main() -> int:
    root = Path(__file__).resolve().parent.parent
    source = root / "res" / "icon-pixel.png"
    output = root / "res" / "icon-pixel.ico"
    temp_staging = root / "res" / "tmp" / "icon-pixel.ico.tmp"

    if not source.is_file():
        print(f"error: missing source image {source}", file=sys.stderr)
        return 1

    try:
        icon = build_icon(source)
    except (OSError, ValueError, zlib.error, struct.error) as error:
        print(f"error: failed to build icon: {error}", file=sys.stderr)
        return 1

    try:
        if output.is_file() and output.read_bytes() == icon:
            print(f"{output.relative_to(root)} is up to date.")
            return 0

        temp_staging.parent.mkdir(parents=True, exist_ok=True)
        temp_staging.write_bytes(icon)
        os.replace(temp_staging, output)
    except OSError as error:
        print(f"error: failed to write icon: {error}", file=sys.stderr)
        return 1

    print(f"wrote {output.relative_to(root)} with sizes {', '.join(str(size) for size in SIZES)}.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
