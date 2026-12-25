"""Export the desktop app icon from the supplied artwork (requires Pillow).

The artwork directory keeps its historical ``cloud-console-icon-source`` name: the
cloud console once shared this source. Cloud-side outputs (``web/public/icons/cloud``
and ``web/src/cloud/brand.ts``) moved to ``UM2API-Cloud`` on 2026-12-25 (#214);
this script now only writes the desktop ``assets/*.ico`` files.
"""

from __future__ import annotations

import hashlib
import json
from pathlib import Path

from PIL import Image


def main() -> None:
    gateway = Path(__file__).resolve().parents[1]
    source = gateway / "assets/cloud-console-icon-source/cutout.png"
    version = hashlib.sha256(source.read_bytes()).hexdigest()[:12]
    with Image.open(source) as original:
        source_size = list(original.size)
        image = original.convert("RGBA")
    alpha = image.getchannel("A")
    if alpha.getextrema()[0] != 0:
        raise ValueError("Cloud icon cutout must contain a transparent background")
    # Trim transparent padding only; retain white faces, clothing and highlights.
    box = alpha.getbbox()
    if box is None:
        raise ValueError("Cloud icon source contains no visible artwork")
    image = image.crop(box)
    side = max(image.size)
    padding = round(side * 0.025)
    square = Image.new("RGBA", (side + padding * 2, side + padding * 2), (0, 0, 0, 0))
    square.paste(image, ((square.width - image.width) // 2, (square.height - image.height) // 2))
    icon = square.resize((512, 512), Image.Resampling.LANCZOS)
    sizes = [(n, n) for n in (16, 24, 32, 48, 64, 96, 128, 256)]
    ico = gateway / "assets/UM云端控制台.ico"
    icon.save(ico, format="ICO", sizes=sizes)
    # A distinct path invalidates Explorer's previously cached opaque icon.
    (gateway / "assets/UM云端控制台-transparent.ico").write_bytes(ico.read_bytes())
    print(json.dumps({"version": version, "source_size": source_size, "crop": box, "ico": str(ico)}, ensure_ascii=False))


if __name__ == "__main__":
    main()
