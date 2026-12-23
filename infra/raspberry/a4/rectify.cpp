// One optical calibration per physical tray. Map the *output* sheet directly
// into the distorted UVC frame, so each pixel is resampled only once.
#include <opencv2/core.hpp>
#include <opencv2/imgproc.hpp>
#include <turbojpeg.h>

#include <algorithm>
#include <array>
#include <cmath>
#include <cstdio>
#include <memory>
#include <stdexcept>
#include <vector>

namespace {
constexpr int W = 210 * 4, H = 297 * 4; // A4, four output samples per mm
using Point = cv::Point2f;
using Quad = std::array<Point, 4>;
using Codec = std::unique_ptr<void, decltype(&tjDestroy)>;
const Quad sheet{{{0, 0}, {W-1, 0}, {W-1, H-1}, {0, H-1}}};

// Search in calibrated paper coordinates. A line must be supported along
// most of its length, so a short clip, pen or hand cannot win by contrast.
constexpr int rays = 64, radius = 144;
struct Edge {
    float offset = 0, tilt = 0, strength = 0;
    float at(float t) const { return offset + tilt * (t - .5f); }
};

float position(int i) { return .1f + .8f * (i + .5f) / rays; }

Edge find_edge(const cv::Mat& strip) {
    cv::Mat scores(strip.size(), CV_8U, cv::Scalar(0));
    for (int i = 0; i < rays; ++i) {
        auto row = strip.ptr<unsigned char>(i);
        for (int j = 3; j < strip.cols - 3; ++j) {
            int delta = std::abs(row[j + 2] + row[j + 1] - row[j - 1] - row[j - 2]);
            scores.at<unsigned char>(i, j) = std::clamp(delta - 4, 0, 16);
        }
    }
    Edge best;
    for (int tilt = -72; tilt <= 72; tilt += 4) {
        std::array<int, 2 * 110 + 1> votes{};
        for (int i = 0; i < rays; ++i) {
            int shift = std::lround(tilt * (position(i) - .5f));
            auto row = scores.ptr<unsigned char>(i) + radius + shift;
            for (int j = -110; j <= 110; ++j) votes[j + 110] += row[j];
        }
        for (int j = -110; j <= 110; ++j) {
            float score = votes[j + 110] / (16.f * rays) - .0009f * std::abs(j) - .001f * std::abs(tilt);
            if (score > best.strength) best = {float(j), float(tilt), score};
        }
    }
    return best;
}

struct Scanner {
    int width, height, quality, inset;
    int pad_x, pad_y, out_w, out_h;
    cv::Rect visible;
    float radial;
    Point centre;
    cv::Matx33f base, plane;
    cv::Mat source[3], page[3], xy[2], fractions[2];
    cv::Mat blurred;
    std::array<int, 511> detail{};
    int sharpen;
    cv::Mat probes[4];
    Quad active = sheet, candidate = sheet;
    int countdown = 0;
    bool track;
    int mode = -1;
    Codec decoder{tjInitDecompress(), tjDestroy};
    Codec encoder{tjInitCompress(), tjDestroy};

    // Division model, with radius measured in half-frame widths.
    Point undistort(Point p) const {
        auto d = p - centre;
        return centre + d / (1.f - radial * d.dot(d));
    }

    Point sample(const cv::Matx33f& transform, float x, float y) const {
        auto p = transform * cv::Vec3f(x, y, 1);
        Point d = Point(p[0], p[1]) / p[2] - centre;
        return centre + d * (2.f / (1.f + std::sqrt(1.f + 4.f * radial * d.dot(d))));
    }

    explicit Scanner(const char* path) {
        cv::FileStorage cfg(path, cv::FileStorage::READ | cv::FileStorage::FORMAT_JSON);
        if (!cfg.isOpened() || !decoder || !encoder)
            throw std::runtime_error("Cannot load A4 profile or JPEG codec");
        width = (int)cfg["source"][0];
        height = (int)cfg["source"][1];
        quality = (int)cfg["quality"];
        inset = (int)cfg["inset"];
        const int expand = cfg["expand_percent"].empty() ? 0 : (int)cfg["expand_percent"];
        if (expand < 0 || expand > 25)
            throw std::runtime_error("Expected expand_percent in [0,25]");
        // Keep the sensor calibration and tracking in sheet coordinates.
        // Grow the output canvas symmetrically rather than shrinking the ink.
        pad_x = (W * expand + 100) / 200;
        pad_y = (H * expand + 100) / 200;
        out_w = W + 2 * pad_x;
        out_h = H + 2 * pad_y;
        // Existing installations retain their calibration when upgrading.
        sharpen = cfg["sharpen"].empty() ? 0 : (int)cfg["sharpen"];
        if (sharpen < 0 || sharpen > 100)
            throw std::runtime_error("Expected sharpen in [0,100]");
        for (int d = -255; d <= 255; ++d) {
            // Soft threshold suppresses paper grain. Bound the boost on ink
            // edges to avoid bright outlines and filling small diacritics.
            int boost = std::min(16, (std::max(0, std::abs(d) - 4) * sharpen + 50) / 100);
            detail[d + 255] = d < 0 ? -boost : boost;
        }
        track = (int)cfg["track"] == 1;
        float k = (float)cfg["radial"];
        if (width < 320 || width > 4096 || height < 240 || height > 2160 ||
            quality < 70 || quality > 100 || inset < 0 || inset > 40 ||
            !std::isfinite(k) || k < 0 || k > 0.4f || cfg["corners"].size() != 4)
            throw std::runtime_error("Invalid A4 dimensions, optics or JPEG quality");
        centre = Point((width - 1) / 2.f, (height - 1) / 2.f);
        radial = k / (centre.x * centre.x);
        Quad raw, flat;
        for (int i = 0; i < 4; ++i) {
            auto point = cfg["corners"][i];
            Point v((float)point[0], (float)point[1]);
            if (point.size() != 2 || !std::isfinite(v.x + v.y) ||
                v.x < -0.05f*width || v.x > 1.05f*width ||
                v.y < -0.05f*height || v.y > 1.05f*height ||
                radial * (v - centre).dot(v - centre) > 0.7f)
                throw std::runtime_error("A4 corner out of frame");
            raw[i] = v;
            flat[i] = undistort(v);
        }
        for (auto& quad : {raw, flat}) {
            if (!cv::isContourConvex(quad) || cv::contourArea(quad, true) < width*height*0.05)
                throw std::runtime_error("Expected A4 corners TL, TR, BR, BL");
        }
        base = cv::getPerspectiveTransform(sheet.data(), flat.data());
        if (track) {
            for (int side = 0; side < 4; ++side) {
                probes[side].create(rays, 2 * radius + 1, CV_32FC2);
                for (int i = 0; i < rays; ++i) {
                    for (int j = -radius; j <= radius; ++j) {
                        float x = side < 2 ? (side == 0 ? 0 : W-1) + j : position(i) * (W-1);
                        float y = side < 2 ? position(i) * (H-1) : (side == 2 ? 0 : H-1) + j;
                        probes[side].at<Point>(i, radius + j) = sample(base, x, y);
                    }
                }
            }
        }
    }

    // Measure small changes around the tray, never a free-running crop of
    // the brightest object in the room. Keep the last fit during page turns.
    bool track_sheet() {
        if (!track || countdown-- > 0) return false;
        countdown = 7;
        Edge edge[4];
        cv::Mat strip;
        for (int i = 0; i < 4; ++i) {
            cv::remap(source[0], strip, probes[i], cv::noArray(), cv::INTER_LINEAR, cv::BORDER_REPLICATE);
            edge[i] = find_edge(strip);
        }
        auto& [left, right, top, bottom] = edge;
        if (left.strength < .42f || right.strength < .42f ||
            std::max(top.strength, bottom.strength) < .46f) return false;
        float scale = (right.offset - left.offset) / (W-1);
        // A lower corner can fall just beyond a very tightly framed camera.
        if (bottom.strength < .46f) bottom = {top.offset + scale * (H-1), top.tilt};
        if (top.strength < .46f) top = {bottom.offset - scale * (H-1), bottom.tilt};
        if (std::abs(scale) > .16f || std::abs(scale - (bottom.offset - top.offset) / (H-1)) > .05f ||
            std::abs(left.tilt - right.tilt) > 32 || std::abs(top.tilt - bottom.tilt) > 32)
            return false;
        Quad next = sheet;
        double moved = 0, jitter = 0;
        for (int i = 0; i < 4; ++i) {
            Edge vertical = sheet[i].x == 0 ? left : right;
            Edge horizontal = sheet[i].y == 0 ? top : bottom;
            auto& p = next[i];
            for (int j = 0; j < 3; ++j) {
                p.x = sheet[i].x + vertical.at(p.y / (H-1));
                p.y = sheet[i].y + horizontal.at(p.x / (W-1));
            }
            moved = std::max(moved, cv::norm(p - active[i]));
            jitter = std::max(jitter, cv::norm(p - candidate[i]));
        }
        candidate = next;
        if (moved < 6 || (mode != -1 && jitter > 5)) return false;
        active = next;
        return true;
    }

    void update_plane() {
        cv::Matx33f correction = cv::getPerspectiveTransform(sheet.data(), active.data());
        plane = base * correction;
        visible = {};
        if (pad_x || pad_y) {
            // Project the four tracked edge intersections first. Only include
            // margins that the camera actually sees, independently per side.
            auto inside = [&](int x, int y) {
                Point p = sample(plane, x, y);
                return p.x >= 1 && p.x <= width-2 && p.y >= 1 && p.y <= height-2;
            };
            auto fits = [&](int l, int t, int r, int b) {
                for (int i = 0; i <= 64; ++i) {
                    int x = l + (r-l)*i/64, y = t + (b-t)*i/64;
                    if (!inside(x,t) || !inside(x,b) || !inside(l,y) || !inside(r,y))
                        return false;
                }
                return true;
            };
            int l = 0, t = 0, r = W-1, b = H-1;
            if (fits(l,t,r,b)) {
                while (l > -pad_x && fits(l-1,t,r,b)) --l;
                while (r < W-1+pad_x && fits(l,t,r+1,b)) ++r;
                while (t > -pad_y && fits(l,t-1,r,b)) --t;
                while (b < H-1+pad_y && fits(l,t,r,b+1)) ++b;
                out_w = (r-l+1) & ~1;
                out_h = (b-t+1) & ~1;
                plane = plane * cv::Matx33f(1, 0, l, 0, 1, t, 0, 0, 1);
            } else {
                // A clipped page cannot be rectified without inventing pixels
                // or cutting ink. Enclose its curved outline in the raw image.
                std::vector<Point> outline;
                for (int i = 0; i <= 64; ++i) {
                    float x = (W-1)*i/64.f, y = (H-1)*i/64.f;
                    outline.push_back(sample(plane, x, 0));
                    outline.push_back(sample(plane, x, H-1));
                    outline.push_back(sample(plane, 0, y));
                    outline.push_back(sample(plane, W-1, y));
                }
                auto box = cv::boundingRect(outline);
                int dx = cvRound(box.width * pad_x / float(W));
                int dy = cvRound(box.height * pad_y / float(H));
                visible = cv::Rect(box.x-dx, box.y-dy, box.width+2*dx, box.height+2*dy)
                          & cv::Rect(0,0,width,height);
                if (visible.empty()) throw std::runtime_error("Page outside camera");
                // Don't lose the opposite edge when the estimated page moves
                // beyond one side of the sensor.
                if (visible.y == 0 || visible.br().y == height) {
                    visible.y = 0;
                    visible.height = height;
                }
                if (visible.x == 0 || visible.br().x == width) {
                    visible.x = 0;
                    visible.width = width;
                }
                float scale = std::min({1.f, (W+2.f*pad_x)/visible.width, (H+2.f*pad_y)/visible.height});
                out_w = std::max(2, cvRound(visible.width * scale) & ~1);
                out_h = std::max(2, cvRound(visible.height * scale) & ~1);
            }
            return;
        }
        // Keep the entire output inside the sensor if the lens clips a
        // sliver of the lower margin. Never stretch one corner in isolation.
        float bottom = H - 1 - inset;
        for (int x = 0; x < W; x += 4) {
            while (bottom > H * .85f && sample(plane, x, bottom).y > height - 2)
                bottom -= 1.f;
        }
        cv::Matx33f inner(1.f - 2.f * inset / (W-1), 0, inset,
                          0, (bottom - inset) / (H-1), inset, 0, 0, 1);
        plane = plane * inner;
    }

    // Chroma samples are centred on the corresponding group of luma pixels.
    void build_map(int index, int x_step, int y_step) {
        int step = index == 0 ? 1 : 2;
        cv::Mat locations(out_h / step, out_w / step, CV_32FC2);
        for (int y = 0; y < locations.rows; ++y) {
            auto row = locations.ptr<Point>(y);
            for (int x = 0; x < locations.cols; ++x) {
                float u = (x + .5f)*step, v = (y + .5f)*step;
                Point p = visible.empty() ? sample(plane, u-.5f, v-.5f)
                    : Point(visible.x + u*visible.width/out_w - .5f,
                            visible.y + v*visible.height/out_h - .5f);
                row[x] = Point((p.x + .5f) / x_step - .5f, (p.y + .5f) / y_step - .5f);
            }
        }
        cv::convertMaps(locations, cv::noArray(), xy[index], fractions[index], CV_16SC2);
    }

    bool process(const unsigned char* data, unsigned long size,
                 unsigned char* output, unsigned long& length) {
        int w, h, subsampling, space;
        if (tjDecompressHeader3(decoder.get(), data, size, &w, &h, &subsampling, &space) < 0 ||
            w != width || h != height || space != TJCS_YCbCr ||
            (subsampling != TJSAMP_422 && subsampling != TJSAMP_420 && subsampling != TJSAMP_444) ||
            length < tjBufSize(W + 2*pad_x, H + 2*pad_y, TJSAMP_420))
            return false; // Never accept an offline placeholder or a different camera mode.
        // Work in planar JPEG colour space. The Pi never expands the whole
        // frame to RGB, and neither chroma plane needs a full-size remap.
        // Mat::create reuses matching buffers. Check even after a corrupt
        // frame changed chroma sizes but failed before committing "mode".
        for (int i = 0; i < 3; ++i)
            source[i].create(tjPlaneHeight(i, h, subsampling), tjPlaneWidth(i, w, subsampling), CV_8U);
        unsigned char* input[] = {source[0].data, source[1].data, source[2].data};
        if (tjDecompressToYUVPlanes(decoder.get(), data, size, input, w, nullptr, h,
                                     TJFLAG_STOPONWARNING) < 0)
            return false;
        if (track_sheet() || mode != subsampling) {
            update_plane();
            build_map(0, 1, 1);
            build_map(1, tjMCUWidth[subsampling] / 8, tjMCUHeight[subsampling] / 8);
            mode = subsampling;
        }
        for (int i = 0; i < 3; ++i) {
            const int m = i == 0 ? 0 : 1;
            cv::remap(source[i], page[i], xy[m], fractions[m], cv::INTER_LINEAR,
                      cv::BORDER_REPLICATE);
        }
        // Restore contrast lost to perspective interpolation, in luma only,
        // before the single JPEG encode shared by preview and snapshot.
        if (sharpen) {
            cv::GaussianBlur(page[0], blurred, {5, 5}, 0);
            cv::parallel_for_(cv::Range(0, out_h), [&](const cv::Range& rows) {
                for (int y = rows.start; y < rows.end; ++y) {
                    auto row = page[0].ptr<unsigned char>(y);
                    auto low = blurred.ptr<unsigned char>(y);
                    for (int x = 0; x < out_w; ++x) {
                        int value = row[x];
                        row[x] = cv::saturate_cast<unsigned char>(value + detail[255 + value - low[x]]);
                    }
                }
            });
        }
        const unsigned char* result[] = {page[0].data, page[1].data, page[2].data};
        return tjCompressFromYUVPlanes(encoder.get(), result, out_w, nullptr, out_h, TJSAMP_420,
                                       &output, &length, quality, TJFLAG_NOREALLOC) == 0;
    }
};
} // namespace

// The loopback transport owns a single scanner and reuses its buffers.
extern "C" Scanner* a4_open(const char* path) noexcept {
    try {
        cv::setNumThreads(2);
        return new Scanner(path);
    } catch (const std::exception& e) {
        std::fprintf(stderr, "%s\n", e.what());
        return nullptr;
    }
}
extern "C" void a4_close(Scanner* s) noexcept { delete s; }
extern "C" unsigned long a4_frame(Scanner* s, const unsigned char* data, unsigned long size,
                                  unsigned char* output, unsigned long capacity) noexcept {
    try {
        if (s->process(data, size, output, capacity)) return capacity;
    } catch (const std::exception& e) {
        std::fprintf(stderr, "%s\n", e.what());
    }
    return 0;
}
