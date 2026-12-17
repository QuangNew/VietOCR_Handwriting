#!/bin/sh
# Run as the normal Pi user on Raspberry Pi OS 64-bit.
set -eu
cd "$(dirname "$0")"
g++ -std=c++17 -fPIC -shared -O3 -Wall -Wextra -I/usr/include/opencv4 \
    rectify.cpp -o rectify.so.new -lopencv_imgproc -lopencv_core -lturbojpeg
mv -f rectify.so.new rectify.so
python3 -B test_scan.py -v
