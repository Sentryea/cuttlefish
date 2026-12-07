#!/usr/bin/env python3
"""Render the shared mark into the packaged icon families on macOS (stdlib + sips/iconutil)."""

from pathlib import Path
import shutil
import struct
import subprocess
import tempfile


ROOT = Path(__file__).resolve().parent


def plate(small):
    name = 'cuttlefish-small.svg' if small else 'cuttlefish.svg'
    mark = (ROOT / name).read_text()
    # The window artwork keeps white-on-black semantics so it can be inverted
    # by the light theme. Packaged system icons use the opposite optical
    # treatment: black artwork on a white tile.
    mark = mark.replace('#ffffff', '__BLACK__').replace('#000000', '#ffffff').replace('__BLACK__', '#000000')
    # Keep the macOS tile's optical margin. At toolbar sizes the animal uses more of the tile.
    x, y, scale = (82, 123, 860 / 32) if small else (134, 173, 756 / 130)
    return f'''<svg xmlns="http://www.w3.org/2000/svg" width="1024" height="1024" viewBox="0 0 1024 1024">
      <rect x="92" y="88" width="840" height="840" rx="191" fill="#ffffff"/>
      <g transform="translate({x} {y}) scale({scale})">{mark}</g>
    </svg>'''


def build(tmp):
    iconset = tmp / 'cuttlefish.iconset'
    iconset.mkdir()
    rendered = {}
    for small in (False, True):
        master = tmp / ('small.svg' if small else 'regular.svg')
        master.write_text(plate(small))
        for size in ((16, 20, 24, 32) if small else (40, 48, 64, 128, 256, 512, 1024)):
            png = tmp / f'{size}.png'
            subprocess.run(['sips', '-s', 'format', 'png', '-z', str(size), str(size), str(master), '--out', str(png)], check=True, stdout=subprocess.DEVNULL)
            rendered[size] = png

    for size in (16, 32, 128, 256, 512):
        for scale, suffix in ((1, ''), (2, '@2x')):
            shutil.copyfile(rendered[size * scale], iconset / f'icon_{size}x{size}{suffix}.png')
    subprocess.run(['iconutil', '-c', 'icns', str(iconset), '-o', str(tmp / 'icon.icns')], check=True)

    sizes = (16, 20, 24, 32, 40, 48, 64, 128, 256)
    images = [rendered[size].read_bytes() for size in sizes]
    entries = bytearray(struct.pack('<HHH', 0, 1, len(sizes)))
    offset = 6 + 16 * len(sizes)
    for size, image in zip(sizes, images):
        entries.extend(struct.pack('<BBBBHHII', size % 256, size % 256, 0, 0, 1, 32, len(image), offset))
        offset += len(image)
    (tmp / 'icon.ico').write_bytes(entries + b''.join(images))
    for source, output in ((rendered[1024], 'icon.png'), (tmp / 'icon.ico', 'icon.ico'), (tmp / 'icon.icns', 'icon.icns')):
        shutil.copyfile(source, ROOT / output)
    public = ROOT.parent / 'web' / 'public'
    public.mkdir(exist_ok=True)
    shutil.copyfile(rendered[32], public / 'favicon.png')


if __name__ == '__main__':
    with tempfile.TemporaryDirectory() as work:
        build(Path(work))
