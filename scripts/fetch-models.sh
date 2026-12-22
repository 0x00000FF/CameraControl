#!/usr/bin/env bash
# Downloads the ONNX models into a directory, verifies them, and makes the
# person model the product prefers out of the published one (person-model/).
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
work=
trap 'rm -rf -- ${partial:+"$partial"} ${work:+"$work"}' EXIT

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

# YOLOX-tiny for wide pictures, in float and with 8-bit integers. Made here with
# a pinned Python and pinned packages, because nobody publishes it.
#
# The same bytes come out on every run and with any number of threads. The int8
# file depends on floating-point results that another kind of processor may
# round differently, so there a different checksum is reported, not refused.
recipe=$(dirname -- "$(readlink -f -- "$0")")/person-model
wide=yolox_tiny_512x320.onnx
int8=yolox_tiny_512x320_int8.onnx
wide_sha=3a42a2eae85707b291521cf57f5c6b2205a679adbd8af0ff7554008b73bbc6aa
int8_sha=d1576b54a76177f94af103d6ddf18ab11d7827436ce46b47b65562633354ec18
uv_version=0.14.0
python_version=3.13.18

# What the files were made from and their checksums, to recognise them again.
state() {
    (cd "$recipe" && sha256sum derive.py pictures.txt requirements.txt)
    (cd "$dir" && sha256sum "$wide" "$int8")
}

derive() {
    local uv_arch uv_sha
    case $(uname -m) in
        x86_64)
            uv_arch=x86_64
            uv_sha=5ef099434875a9c9178db4c6d058b829f9b0619aaf9258ee38dec848acc216b9
            ;;
        aarch64)
            uv_arch=aarch64
            uv_sha=8c02faed8eca1fba99194a9ee56c4795ff78d894bb28559cc2898257d7a88fef
            ;;
        *)
            echo "warning: cannot make $int8 on $(uname -m); yolox_tiny.onnx will be used" >&2
            return
            ;;
    esac
    work=$(mktemp -d -- "$dir/.person-model.XXXXXX")
    mkdir -- "$work/uv" "$work/pictures"

    echo "fetching the tools for $int8"
    curl --fail --location --silent --show-error --proto '=https' --retry 3 --connect-timeout 20 \
        --output "$work/uv.tar.gz" -- \
        "https://github.com/astral-sh/uv/releases/download/$uv_version/uv-$uv_arch-unknown-linux-gnu.tar.gz"
    matches "$work/uv.tar.gz" "$uv_sha" || { echo "checksum mismatch for uv" >&2; exit 1; }
    tar -xzf "$work/uv.tar.gz" -C "$work/uv" --strip-components=1
    export UV_CACHE_DIR=$work/cache UV_PYTHON_INSTALL_DIR=$work/python UV_NO_CONFIG=1
    "$work/uv/uv" venv --quiet --managed-python --python "$python_version" "$work/venv"
    "$work/uv/uv" pip install --quiet --python "$work/venv/bin/python" --require-hashes \
        --only-binary :all: --requirement "$recipe/requirements.txt"

    echo "fetching the calibration pictures"
    local id sha
    while read -r id sha _; do
        [[ -n $id && $id != \#* ]] || continue
        curl --fail --silent --show-error --proto '=https' --retry 3 --connect-timeout 20 \
            --output "$work/pictures/$id.jpg" -- \
            "https://s3.amazonaws.com/open-images-dataset/validation/$id.jpg"
        matches "$work/pictures/$id.jpg" "$sha" || {
            echo "checksum mismatch for picture $id" >&2
            exit 1
        }
    done < "$recipe/pictures.txt"

    echo "making   $int8"
    "$work/venv/bin/python" -I "$recipe/derive.py" "$dir/yolox_tiny.onnx" "$work/pictures" \
        "$work/$wide" "$work/$int8"
    if ! matches "$work/$wide" "$wide_sha"; then
        echo "checksum mismatch for $wide: got $(sha256sum < "$work/$wide")" >&2
        exit 1
    fi
    if ! matches "$work/$int8" "$int8_sha"; then
        echo "warning: $int8 differs from the one that was tested, as it may on another processor" >&2
    fi
    chmod 644 -- "$work/$wide" "$work/$int8"
    mv -f -- "$work/$wide" "$work/$int8" "$dir/"
    state > "$dir/.person-model"
    rm -rf -- "$work"
    work=
}

if [[ ! -d $recipe ]]; then
    echo "warning: $recipe is missing; yolox_tiny.onnx will be used" >&2
elif [[ -f $dir/.person-model && $(state 2>/dev/null) == "$(< "$dir/.person-model")" ]]; then
    echo "ok       $int8"
else
    derive
fi
echo "models ready in $dir"
