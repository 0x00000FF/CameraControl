#!/usr/bin/env bash
# Downloads the ONNX models into a directory and verifies them.
# Safe to run again: files that already match are left alone.
#
#   YOLOX-tiny  people           Apache-2.0  Megvii-BaseDetection/YOLOX
#   YuNet       faces            MIT         opencv/opencv_zoo
#   SFace       face embeddings  Apache-2.0  opencv/opencv_zoo
set -euo pipefail

if [[ $# -ne 1 || -z $1 || $1 == -* ]]; then
    echo "usage: ${0##*/} <target-directory>   (models.dir in the config)" >&2
    exit 2
fi
dir=$1
mkdir -p -- "$dir"

partial=
trap 'if [[ -n $partial ]]; then rm -f -- "$partial"; fi' EXIT

matches() { [[ -f $1 ]] && [[ $(sha256sum < "$1") == "$2  -" ]]; }

fetch() {
    local file=$1 sha=$2 url=$3
    if matches "$dir/$file" "$sha"; then
        echo "ok       $file"
        return
    fi
    echo "fetching $file"
    partial=$(mktemp -- "$dir/.$file.XXXXXX")
    curl --fail --location --silent --show-error --proto '=https' --retry 3 --connect-timeout 20 \
        --output "$partial" -- "$url"
    if ! matches "$partial" "$sha"; then
        echo "checksum mismatch for $url: got $(sha256sum < "$partial")" >&2
        exit 1
    fi
    chmod 644 -- "$partial"
    mv -f -- "$partial" "$dir/$file"
    partial=
}

zoo=https://github.com/opencv/opencv_zoo/raw/main/models
fetch yolox_tiny.onnx \
    427cc366d34e27ff7a03e2899b5e3671425c262ea2291f88bb942bc1cc70b0f7 \
    https://github.com/Megvii-BaseDetection/YOLOX/releases/download/0.1.1rc0/yolox_tiny.onnx
fetch face_detection_yunet_2023mar.onnx \
    8f2383e4dd3cfbb4553ea8718107fc0423210dc964f9f4280604804ed2552fa4 \
    "$zoo/face_detection_yunet/face_detection_yunet_2023mar.onnx"
fetch face_recognition_sface_2021dec.onnx \
    0ba9fbfa01b5270c96627c4ef784da859931e02f04419c829e83484087c34e79 \
    "$zoo/face_recognition_sface/face_recognition_sface_2021dec.onnx"
echo "models ready in $dir"
