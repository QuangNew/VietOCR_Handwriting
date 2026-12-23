"""Adapt the Native–ViHOCR_1 handoff to the persistent CPU/CUDA/DirectML worker."""
import base64
from collections.abc import Iterator
import io
import math
import time

import cv2
import numpy as np
from PIL import Image

from native import viethandocr_application as native


MAX_LINES = 200
# Native builds several full-size masks and label arrays. Cap its working image
# so several workers can handle phone photos without exhausting host RAM.
MAX_WORK_PIXELS = 4_000_000
MAX_WORK_SIDE = 4096
PREVIEW_MAX_SIDE = 720
LINE_THUMB_MAX_W = 420
LINE_THUMB_HEIGHT = 48


def read_document(path, max_pixels: int) -> Image.Image:
    with Image.open(path) as source:
        if source.format not in {"JPEG", "PNG", "WEBP"}:
            raise ValueError("Chỉ hỗ trợ ảnh JPEG, PNG và WebP.")
        if min(source.size) < 2 or source.width * source.height > max_pixels:
            raise ValueError("Ảnh vượt giới hạn kích thước. Hãy cắt vùng chữ trước khi gửi.")
        return native.decode_image(source)


def _working_image(image: Image.Image) -> Image.Image:
    scale = min(
        1.0,
        math.sqrt(MAX_WORK_PIXELS / (image.width * image.height)),
        MAX_WORK_SIDE / max(image.size),
    )
    if scale == 1:
        return image
    return image.resize(
        (max(2, int(image.width * scale)), max(2, int(image.height * scale))),
        Image.Resampling.LANCZOS,
        reducing_gap=3.0,
    )


def _encode_jpeg_data_url(image: Image.Image, max_side: int = PREVIEW_MAX_SIDE, quality: int = 72) -> str:
    rgb = image.convert("RGB")
    if max(rgb.size) > max_side:
        scale = max_side / max(rgb.size)
        rgb = rgb.resize(
            (max(2, round(rgb.width * scale)), max(2, round(rgb.height * scale))),
            Image.Resampling.LANCZOS,
        )
    buf = io.BytesIO()
    rgb.save(buf, format="JPEG", quality=quality, optimize=True)
    return "data:image/jpeg;base64," + base64.b64encode(buf.getvalue()).decode("ascii")


def encode_line_thumb(prepared: Image.Image) -> str:
    rgb = prepared.convert("RGB")
    h = LINE_THUMB_HEIGHT
    w = max(24, min(LINE_THUMB_MAX_W, round(rgb.width * h / max(1, rgb.height))))
    thumb = rgb.resize((w, h), Image.Resampling.LANCZOS)
    buf = io.BytesIO()
    thumb.save(buf, format="JPEG", quality=70, optimize=True)
    return "data:image/jpeg;base64," + base64.b64encode(buf.getvalue()).decode("ascii")


def _order_quad(pts: np.ndarray) -> np.ndarray:
    pts = np.asarray(pts, dtype=np.float64).reshape(4, 2)
    s = pts.sum(axis=1)
    d = pts[:, 1] - pts[:, 0]
    tl = pts[int(np.argmin(s))]
    br = pts[int(np.argmax(s))]
    tr = pts[int(np.argmin(d))]
    bl = pts[int(np.argmax(d))]
    return np.array([tl, tr, br, bl], dtype=np.float64)


def _scale_polygon(poly, sx: float, sy: float, orig_w: int, orig_h: int) -> list[list[float]]:
    out = []
    for pt in poly:
        x = max(0.0, min(float(orig_w), float(pt[0]) * sx))
        y = max(0.0, min(float(orig_h), float(pt[1]) * sy))
        out.append([round(x, 1), round(y, 1)])
    return out


def _poly_bbox(poly: list[list[float]]) -> list[float]:
    xs = [p[0] for p in poly]
    ys = [p[1] for p in poly]
    return [round(min(xs), 1), round(min(ys), 1), round(max(xs), 1), round(max(ys), 1)]


def _tight_line_source_polygon(crop: dict, document: dict, work_w: int, work_h: int) -> list[list[float]]:
    """Build a tight oriented ink-core quad in source space so tall ascenders/descenders or tilt never bleed onto neighbor lines."""
    box = crop.get("bbox") or [0, 0, work_w, work_h]
    mask = crop.get("mask")
    if mask is not None:
        mask_arr = np.asarray(mask, dtype=bool)
        if mask_arr.ndim == 2 and mask_arr.size > 0:
            ys, xs = np.nonzero(mask_arr)
            if len(xs) >= 12:
                x0, y0 = float(box[0]), float(box[1])
                gx = x0 + xs.astype(np.float64)
                gy = y0 + ys.astype(np.float64)
                xmin = float(np.percentile(gx, 0.5))
                xmax = float(np.percentile(gx, 99.5))
                mx = float(np.mean(gx))
                my = float(np.median(gy))
                slope = 0.0
                if xmax - xmin >= 40.0:
                    dx = gx - mx
                    denom = float(np.dot(dx, dx))
                    if denom > 1.0:
                        slope = float(np.dot(dx, gy - my) / denom)
                        slope = max(-0.22, min(0.22, slope))
                residuals = gy - (slope * (gx - mx) + my)
                top_off = float(np.percentile(residuals, 10))
                bot_off = float(np.percentile(residuals, 90))
                core_h = max(8.0, bot_off - top_off)
                pad = max(1.5, core_h * 0.08)
                top_off -= pad
                bot_off += pad
                corners = np.float64(
                    [
                        [xmin, slope * (xmin - mx) + my + top_off],
                        [xmax, slope * (xmax - mx) + my + top_off],
                        [xmax, slope * (xmax - mx) + my + bot_off],
                        [xmin, slope * (xmin - mx) + my + bot_off],
                    ]
                ) - 0.5
                mapped = cv2.perspectiveTransform(
                    corners[:, None, :], np.linalg.inv(document["source_to_working"])
                )
                return mapped[:, 0, :].tolist()
    if "source_polygon" in crop and crop["source_polygon"] is not None:
        return crop["source_polygon"]
    return native.scanner_source_polygon(box, document["source_to_working"])


def _clamp_adjacent_line_polys(polys: list[list[list[float]]]) -> list[list[list[float]]]:
    """Ensure vertically adjacent overlapping line quads never cross each other's centerline midpoint."""
    if len(polys) < 2:
        return polys
    out = [[[float(p[0]), float(p[1])] for p in poly] for poly in polys]
    meta = []
    for idx, poly in enumerate(out):
        if len(poly) != 4:
            continue
        xs = [p[0] for p in poly]
        ys = [p[1] for p in poly]
        meta.append((idx, min(xs), max(xs), (min(ys) + max(ys)) * 0.5))
    meta.sort(key=lambda m: m[3])
    for k in range(len(meta) - 1):
        i_prev, px0, px1, pcy = meta[k]
        i_curr, cx0, cx1, ccy = meta[k + 1]
        overlap = min(px1, cx1) - max(px0, cx0)
        min_w = max(1.0, min(px1 - px0, cx1 - cx0))
        pitch = ccy - pcy
        if overlap <= 0.15 * min_w or pitch <= 6.0:
            continue
        mid_y = (pcy + ccy) * 0.5
        gap = max(2.0, pitch * 0.12)
        prev_bot_cap = mid_y - gap * 0.5
        curr_top_cap = mid_y + gap * 0.5
        prev_poly = out[i_prev]
        curr_poly = out[i_curr]
        for corner_i in (2, 3):
            if prev_poly[corner_i][1] > prev_bot_cap:
                prev_poly[corner_i][1] = round(max(prev_poly[3 - corner_i][1] + 6.0, prev_bot_cap), 1)
        for corner_i in (0, 1):
            if curr_poly[corner_i][1] < curr_top_cap:
                curr_poly[corner_i][1] = round(min(curr_poly[3 - corner_i][1] - 6.0, curr_top_cap), 1)
    return out


def _extract_paper_quad(
    source_paper: np.ndarray,
    route: str,
    orig_w: int,
    orig_h: int,
    work_w: int,
    work_h: int,
    line_polys: list[list[list[float]]],
) -> tuple[bool, list[list[float]]]:
    sx = orig_w / max(1, work_w)
    sy = orig_h / max(1, work_h)
    line_pts_work = (
        np.array([[p[0] / sx, p[1] / sy] for poly in line_polys for p in poly], dtype=np.float32)
        if line_polys
        else None
    )
    if route == "scanner" and source_paper is not None and source_paper.any():
        mask = (source_paper.astype(np.uint8) * 255)
        k = max(3, int(round(min(work_w, work_h) * 0.012)) | 1)
        kernel = cv2.getStructuringElement(cv2.MORPH_RECT, (k, k))
        opened = cv2.morphologyEx(mask, cv2.MORPH_OPEN, kernel)
        contours, _ = cv2.findContours(opened if opened.any() else mask, cv2.RETR_EXTERNAL, cv2.CHAIN_APPROX_SIMPLE)
        if contours:
            largest = max(contours, key=cv2.contourArea)
            contour_pts = largest.reshape(-1, 2).astype(np.float32)
            # Union paper contour with every detected text line so Lens NEVER cuts off a single character
            if line_pts_work is not None and len(line_pts_work) >= 3:
                combined = np.vstack([contour_pts, line_pts_work])
            else:
                combined = contour_pts
            hull = cv2.convexHull(combined)
            hull_area = max(1.0, cv2.contourArea(hull))
            peri = cv2.arcLength(hull, True)
            quad = None
            for eps in (0.018, 0.028, 0.04, 0.055):
                approx = cv2.approxPolyDP(hull, eps * peri, True)
                if len(approx) == 4 and cv2.isContourConvex(approx):
                    if cv2.contourArea(approx) >= 0.80 * hull_area:
                        quad = approx.reshape(4, 2)
                        break
            if quad is None:
                rect = cv2.minAreaRect(hull)
                quad = cv2.boxPoints(rect)
            ordered = _order_quad(quad)
            # Slight outward safety padding (+1.2% of image min side)
            cx, cy = ordered.mean(axis=0)
            pad = min(work_w, work_h) * 0.012
            dirs = ordered - np.array([cx, cy])
            norms = np.maximum(1.0, np.linalg.norm(dirs, axis=1, keepdims=True))
            padded = ordered + (dirs / norms) * pad
            return True, _scale_polygon(padded, sx, sy, orig_w, orig_h)

    if line_polys:
        xs = [p[0] for poly in line_polys for p in poly]
        ys = [p[1] for poly in line_polys for p in poly]
        pad_x = max(10.0, orig_w * 0.04)
        pad_y = max(10.0, orig_h * 0.04)
        x0 = max(0.0, min(xs) - pad_x)
        y0 = max(0.0, min(ys) - pad_y)
        x1 = min(float(orig_w), max(xs) + pad_x)
        y1 = min(float(orig_h), max(ys) + pad_y)
        return False, [[round(x0, 1), round(y0, 1)], [round(x1, 1), round(y0, 1)], [round(x1, 1), round(y1, 1)], [round(x0, 1), round(y1, 1)]]

    mx = round(orig_w * 0.02, 1)
    my = round(orig_h * 0.02, 1)
    return False, [[mx, my], [round(orig_w - mx, 1), my], [round(orig_w - mx, 1), round(orig_h - my, 1)], [mx, round(orig_h - my, 1)]]


def _build_previews(work: Image.Image, document: dict, paper_quad_work: np.ndarray | None) -> dict[str, str]:
    overlay = np.array(work.convert("RGB"), dtype=np.float32)
    outside = ~document["source_paper"]
    discarded = document["source_discarded"]
    if outside.any():
        overlay[outside] = overlay[outside] * 0.52 + np.array([235.0, 68.0, 56.0], dtype=np.float32) * 0.48
    if discarded.any():
        overlay[discarded] = overlay[discarded] * 0.68 + np.array([245.0, 168.0, 42.0], dtype=np.float32) * 0.32
    overlay_u8 = np.clip(overlay, 0, 255).astype(np.uint8)
    if paper_quad_work is not None:
        pts = np.round(paper_quad_work).astype(np.int32).reshape((-1, 1, 2))
        thickness = max(2, int(round(max(work.size) / 360.0)))
        cv2.polylines(overlay_u8, [pts], True, (114, 230, 138), thickness, cv2.LINE_AA)

    ink_only = Image.fromarray(document["ink_image"]).convert("RGB")
    ink_mask_arr = np.where(document["ink_mask"], 22, 248).astype(np.uint8)
    ink_mask_img = Image.fromarray(ink_mask_arr).convert("RGB")
    return {
        "paperOverlay": _encode_jpeg_data_url(Image.fromarray(overlay_u8)),
        "inkOnly": _encode_jpeg_data_url(ink_only),
        "inkMask": _encode_jpeg_data_url(ink_mask_img),
    }


def _crops(image: Image.Image, layout: str):
    config = native.APPLICATION_AUTO_SCANNER_CONFIG
    work = _working_image(image)
    t_pre = time.perf_counter()
    document = native.preprocess_document(work, config, mode="auto", filter_tray=layout == "auto")
    preprocess_ms = (time.perf_counter() - t_pre) * 1000.0
    if not document["foreground"].any():
        raise ValueError("Không phát hiện nét chữ. Hãy chọn ảnh rõ hơn hoặc cắt vùng chữ.")
    scanner = document["route"] == "scanner"
    t_seg = time.perf_counter()
    if layout == "line":
        # A user chose an already cropped line. Keep it together, including marks.
        box = document.get("ink_bbox") or [0, 0, work.width, work.height]
        poly = native.scanner_source_polygon(box, document["source_to_working"])
        crops = [
            {"line_id": 1, "image": document["ink_image"], "mask": document["ink_mask"], "bbox": box, "source_polygon": poly}
            if scanner else {"line_id": 1, "image": document["native_gray"], "bbox": box, "source_polygon": poly}
        ]
    elif layout == "auto":
        result = native.segment_native_adaptive(document["native_gray"], keep_branches=False)["result"]
        if result is None:
            raise ValueError("Không tách được dòng chữ. Hãy cắt một dòng và chọn Một dòng.")
        crops = native.document_line_crops(document, result) if scanner else result["crops"]
    else:
        raise ValueError("Chế độ đọc không hợp lệ.")
    segment_ms = (time.perf_counter() - t_seg) * 1000.0
    if not crops:
        raise ValueError("Không tách được dòng chữ. Hãy cắt một dòng và chọn Một dòng.")
    if len(crops) > MAX_LINES:
        raise ValueError(f"Tối đa {MAX_LINES} dòng mỗi ảnh. Hãy chia trang thành nhiều ảnh.")
    return crops, scanner, config.line_render, work, document, preprocess_ms, segment_ms


def prepare_lines(image: Image.Image, layout: str) -> tuple[int, Iterator[Image.Image]]:
    crops, scanner, render, *_ = _crops(image, layout)

    def prepared():
        for crop in crops:
            if scanner:
                yield native.prepare_scanner_line(crop, render)[1]
            else:
                rgb = Image.fromarray(np.asarray(crop["image"])).convert("RGB")
                yield native.prepare_image(rgb, "v2c")[0]

    return len(crops), prepared()


def prepare_document_bundle(image: Image.Image, layout: str) -> dict:
    """Run Native preprocessing + line segmentation and expose Lens & Pipeline metadata."""
    orig_w, orig_h = image.size
    crops, scanner, render, work, document, preprocess_ms, segment_ms = _crops(image, layout)
    work_w, work_h = work.size
    sx = orig_w / max(1, work_w)
    sy = orig_h / max(1, work_h)

    raw_scaled_polys = []
    for crop in crops:
        raw_poly = _tight_line_source_polygon(crop, document, work_w, work_h)
        raw_scaled_polys.append(_scale_polygon(raw_poly, sx, sy, orig_w, orig_h))
    line_polys = _clamp_adjacent_line_polys(raw_scaled_polys)

    line_metas = []
    for idx, (crop, scaled_poly) in enumerate(zip(crops, line_polys), 1):
        line_metas.append(
            {
                "lineId": int(crop.get("line_id", idx)),
                "polygon": scaled_poly,
                "bbox": _poly_bbox(scaled_poly),
            }
        )

    paper_detected, paper_quad = _extract_paper_quad(
        document["source_paper"], document["route"], orig_w, orig_h, work_w, work_h, line_polys
    )
    paper_quad_work = np.array([[p[0] / sx, p[1] / sy] for p in paper_quad], dtype=np.float64)
    previews = _build_previews(work, document, paper_quad_work)

    def prepared():
        for crop, meta in zip(crops, line_metas):
            if scanner:
                img = native.prepare_scanner_line(crop, render)[1]
            else:
                rgb = Image.fromarray(np.asarray(crop["image"])).convert("RGB")
                img = native.prepare_image(rgb, "v2c")[0]
            yield meta, img

    return {
        "total": len(crops),
        "lines": prepared(),
        "sourceWidth": orig_w,
        "sourceHeight": orig_h,
        "workWidth": work_w,
        "workHeight": work_h,
        "route": str(document["route"]),
        "reasons": [str(r) for r in document.get("reasons", [])],
        "geometry": str(document.get("geometry", "identity")),
        "reviewFlags": [str(f) for f in document.get("review_flags", [])],
        "paperDetected": paper_detected,
        "paperQuad": paper_quad,
        "preprocessMs": round(preprocess_ms, 2),
        "segmentMs": round(segment_ms, 2),
        "previews": previews,
    }
