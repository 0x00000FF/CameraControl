#!/usr/bin/env bash
# Downloads the footage used by docs/TESTING.md. For local tests only: it shows
# real people. Never commit it, never pass it on, never try to find out who
# somebody is. Safe to run again: finished files are left alone.
#
#   chokepoint  people passing portals, ids        non-commercial research and
#               (NICTA, zenodo.org/records/815657)  personal experimentation
#   caviar      lobby and shop entrances           CC BY-SA
#               (EC project IST 2001 37540, homepages.inf.ed.ac.uk/rbf/CAVIAR)
#   intel       offices, shops, one by one         CC BY 4.0
#               (github.com/intel-iot-devkit/sample-videos)
#   meva        doors, stairs, lobbies, thermal    CC BY 4.0
#               (mevadata.org), 78 clips of 5 min
#   opencv      vtest.avi, street from above       Apache-2.0
#
# Read each owner's terms before using it for anything but testing.
set -euo pipefail

usage() {
    echo "usage: ${0##*/} <target-directory> [chokepoint|caviar|meva|intel|opencv]..." >&2
    echo "The directory must be outside the repository; everything needs about 30 GB." >&2
    exit 2
}
[[ $# -ge 1 && -n $1 && $1 != -* ]] || usage
mkdir -p -- "$1"
dir=$(cd -- "$1" && pwd -P)
shift
repo=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd -P)
if [[ $dir/ == "$repo"/* ]]; then
    echo "$dir is inside the repository; footage must stay out of it" >&2
    exit 2
fi
[[ $# -gt 0 ]] || set -- opencv intel caviar meva chokepoint

get() { # url file
    [[ -s $2 ]] && return
    mkdir -p -- "$(dirname -- "$2")"
    echo "fetching ${2#"$dir"/}"
    # Every try starts over: three archives came out damaged when tries continued.
    curl --fail --location --silent --show-error --proto '=https' --retry 5 --retry-delay 5 \
        --connect-timeout 20 --speed-limit 1000 --speed-time 60 --output "$2.partial" -- "$1"
    mv -- "$2.partial" "$2"
}

chokepoint_one() { # name md5
    local d=$dir/chokepoint name=$1 sum=$2 seq frames
    local archive=$d/$name.tar.xz work=$d/$name.tmp
    [[ -e $d/$name.done ]] && return
    get "https://zenodo.org/api/records/815657/files/$name.tar.xz/content" "$archive" || return
    echo "$sum  $archive" | md5sum --check --quiet || { rm -f -- "$archive"; return 1; }
    rm -rf -- "$work"
    mkdir -- "$work"
    tar -xJf "$archive" -C "$work" --no-same-owner || return
    if [[ $name == groundtruth ]]; then
        mkdir -p -- "$d/groundtruth"
        find "$work" -name '*.xml' -exec mv -t "$d/groundtruth" -- {} +
    else
        # The camera's own JPEGs, repacked without touching a pixel. The file
        # names are frame numbers and may have gaps, so they are kept too.
        # Each camera is an archive inside the archive.
        find "$work" -name '*.tar.xz' -exec tar -xJf {} -C "$work" --no-same-owner \; || return
        while read -r seq; do
            frames=$(find "$seq" -maxdepth 1 -name '*.jpg' | sort)
            xargs -d '\n' cat <<<"$frames" |
                ffmpeg -nostdin -loglevel error -y -f mjpeg -framerate 30 -i pipe:0 -c copy "$d/${seq##*/}.mkv" || return
            xargs -d '\n' basename -a -s .jpg <<<"$frames" > "$d/${seq##*/}.frames"
        done < <(find "$work" -name '*.jpg' -printf '%h\n' | sort -u)
        if ! compgen -G "$d/$name*.mkv" > /dev/null; then
            echo "no pictures found in $name.tar.xz" >&2
            return 1
        fi
    fi
    rm -rf -- "$work" "$archive"
    touch -- "$d/$name.done"
}

chokepoint() {
    local name sum failed=0
    mkdir -p -- "$dir/chokepoint"
    # Zenodo serves each connection slowly; three at once stay polite.
    while read -r name sum; do
        while [[ $(jobs -rp | wc -l) -ge 3 ]]; do wait -n || failed=1; done
        chokepoint_one "$name" "$sum" &
    done <<'LIST'
groundtruth 5c9d4d38a1c614905fe48da48ecdf06c
P1E_S1 195191772856c1a62650a1d47e897b2a
P1E_S2 bc58ad9ef36ceb92da592cb092353d55
P1E_S3 8f0c55f28905cb922f4f6513d55c2646
P1E_S4 44516946b1d19c14f5b129a27492fb51
P1L_S1 5673a77c62b4e70d0f6871d1635df367
P1L_S2 58cebfdd0d1ae5e4a62aa726f5f6fd85
P1L_S3 cd54163ad2f3ae275767468ebe0a8f29
P1L_S4 0a6c8e1dab78ed8c15d013845f0bf49b
P2E_S1 eaab899f03df2bebc0864e4f5ff3a799
P2E_S2 cc464106ef29e363b67fdfbfd5e25ed9
P2E_S3 24e77e3b6dad281e867017b008c4ee86
P2E_S4 478d22bd2f18307ceb7151bb198318a3
P2E_S5 e6bca312e40ebebdfb709f2315eebf80
P2L_S1 11cddc4b3e5d0c6fdcd72430f6a9023c
P2L_S2 032c7c0707b02079616fae27b468daeb
P2L_S3 8c88d48efae3958a6a74fccae06c05b9
P2L_S4 8e656c89fb3925999921208ce65b6f70
P2L_S5 14b28f3d83a75b62d3aa6ad5ee117843
LIST
    while [[ $(jobs -rp | wc -l) -gt 0 ]]; do wait -n || failed=1; done
    return "$failed"
}

caviar() {
    local base=https://groups.inf.ed.ac.uk/vision/DATASETS/CAVIAR/CAVIARDATA1 page link
    page=$(curl --fail --location --silent --show-error --proto '=https' -- "$base/")
    while read -r link; do
        case $link in
            http*/CAVIARDATA1/*) link=${link##*/CAVIARDATA1/} ;;
            http* | xmlcaviar* | *..*..*) continue ;;
        esac
        # A few links on the page are dead.
        get "$base/$link" "$dir/caviar/${link##*/}" || echo "not available: $link" >&2
    done < <(grep -oiE 'href="[^"]+\.(mpg|xml)"' <<<"$page" | cut -d'"' -f2 | sort -u)
}

meva() {
    local base=https://mevadata-public-01.s3.amazonaws.com/drops-123-r13 path kind
    local notes=https://gitlab.kitware.com/meva/meva-data-repo/-/raw/421841a75577b697c314e952e585aecbb1b99e17/annotation/DIVA-phase-2/MEVA
    while read -r path; do
        get "$base/${path#*/}.r13.avi" "$dir/meva/${path##*/}.avi"
        for kind in activities geom; do
            get "$notes/$path.$kind.yml" "$dir/meva/${path##*/}.$kind.yml"
        done
    done <<'LIST'
kitware/2018-03-07/16/2018-03-07.16-50-00.16-55-00.school.G419
kitware/2018-03-09/10/2018-03-09.10-10-00.10-15-00.school.G419
kitware-meva-training/2018-03-09/10/2018-03-09.10-15-00.10-20-00.school.G419
kitware/2018-03-09/10/2018-03-09.10-40-00.10-45-00.school.G419
kitware-meva-training/2018-03-07/16/2018-03-07.16-50-01.16-55-01.school.G420
kitware-meva-training/2018-03-09/10/2018-03-09.10-15-01.10-20-01.school.G420
kitware/2018-03-07/11/2018-03-07.11-05-00.11-10-00.admin.G326
kitware/2018-03-07/11/2018-03-07.11-10-00.11-15-00.admin.G326
kitware/2018-03-07/17/2018-03-07.16-55-01.17-00-01.admin.G326
kitware-meva-training/2018-03-07/11/2018-03-07.11-05-01.11-10-01.admin.G329
kitware/2018-03-07/17/2018-03-07.16-55-00.17-00-00.admin.G329
kitware/2018-03-07/17/2018-03-07.17-30-00.17-35-00.admin.G329
kitware-meva-training/2018-03-07/11/2018-03-07.10-55-01.11-00-01.school.G421
kitware-meva-training/2018-03-07/17/2018-03-07.17-20-00.17-25-00.school.G421
kitware/2018-03-09/10/2018-03-09.10-40-01.10-45-01.admin.G326
kitware/2018-03-07/17/2018-03-07.17-20-01.17-25-01.school.G420
kitware/2018-03-11/11/2018-03-11.11-20-00.11-25-00.school.G419
kitware-meva-training/2018-03-11/11/2018-03-11.11-25-00.11-30-00.school.G419
kitware/2018-03-11/11/2018-03-11.11-50-00.11-55-00.school.G419
kitware/2018-03-11/16/2018-03-11.16-35-01.16-40-01.school.G419
kitware/2018-03-11/17/2018-03-11.17-10-01.17-15-01.school.G419
kitware-meva-training/2018-03-12/10/2018-03-12.10-40-01.10-45-01.school.G419
kitware-meva-training/2018-03-13/16/2018-03-13.16-20-01.16-25-01.school.G419
kitware-meva-training/2018-03-13/16/2018-03-13.16-25-01.16-30-01.school.G419
kitware-meva-training/2018-03-15/16/2018-03-15.15-55-01.16-00-01.school.G419
kitware-meva-training/2018-03-15/15/2018-03-15.15-40-01.15-45-01.school.G419
kitware/2018-03-11/11/2018-03-11.11-20-00.11-25-00.school.G420
kitware/2018-03-11/11/2018-03-11.11-25-00.11-30-00.school.G420
kitware/2018-03-11/11/2018-03-11.11-45-00.11-50-00.school.G420
kitware-meva-training/2018-03-11/14/2018-03-11.14-15-00.14-20-00.school.G420
kitware-meva-training/2018-03-12/11/2018-03-12.11-10-01.11-15-01.school.G420
kitware-meva-training/2018-03-15/15/2018-03-15.15-40-01.15-45-00.school.G420
kitware-meva-training/2018-03-11/11/2018-03-11.11-25-01.11-30-01.admin.G326
kitware-meva-training/2018-03-11/12/2018-03-11.11-55-01.12-00-01.admin.G326
kitware-meva-training/2018-03-11/17/2018-03-11.17-10-01.17-15-01.admin.G326
kitware/2018-03-11/16/2018-03-11.16-10-01.16-15-01.admin.G326
kitware/2018-03-12/10/2018-03-12.10-30-00.10-35-00.admin.G326
kitware-meva-training/2018-03-12/10/2018-03-12.10-40-00.10-45-00.admin.G326
kitware-meva-training/2018-03-15/14/2018-03-15.14-50-01.14-55-01.admin.G326
kitware-meva-training/2018-03-15/15/2018-03-15.15-05-01.15-10-01.admin.G326
kitware-meva-training/2018-03-15/15/2018-03-15.15-10-01.15-15-01.admin.G326
kitware-meva-training/2018-03-15/15/2018-03-15.15-50-01.15-55-01.admin.G326
kitware-meva-training/2018-03-11/11/2018-03-11.11-25-00.11-30-00.admin.G329
kitware-meva-training/2018-03-11/12/2018-03-11.11-55-00.12-00-01.admin.G329
kitware/2018-03-11/16/2018-03-11.16-20-01.16-25-01.admin.G329
kitware/2018-03-12/10/2018-03-12.10-30-01.10-35-01.admin.G329
kitware/2018-03-12/10/2018-03-12.10-40-01.10-45-01.admin.G329
kitware-meva-training/2018-03-15/15/2018-03-15.15-05-01.15-10-01.admin.G329
kitware-meva-training/2018-03-15/15/2018-03-15.15-10-01.15-15-01.admin.G329
kitware-meva-training/2018-03-15/15/2018-03-15.15-50-01.15-55-01.admin.G329
kitware/2018-03-07/17/2018-03-07.17-00-00.17-05-00.bus.G331
kitware-meva-training/2018-03-07/17/2018-03-07.17-30-00.17-35-00.bus.G331
kitware-meva-training/2018-03-15/15/2018-03-15.15-05-00.15-10-00.bus.G331
kitware-meva-training/2018-03-15/15/2018-03-15.15-45-00.15-50-00.bus.G331
kitware/2018-03-15/16/2018-03-15.15-55-00.16-00-00.bus.G331
kitware/2018-03-11/11/2018-03-11.11-30-01.11-35-01.school.G421
kitware/2018-03-11/16/2018-03-11.16-20-00.16-25-00.school.G421
kitware/2018-03-15/15/2018-03-15.15-30-00.15-35-00.school.G421
kitware/2018-03-07/17/2018-03-07.17-20-00.17-25-00.bus.G508
kitware/2018-03-15/14/2018-03-15.14-50-00.14-55-00.bus.G508
kitware-meva-training/2018-03-15/15/2018-03-15.15-00-00.15-05-00.bus.G508
kitware-meva-training/2018-03-15/15/2018-03-15.15-35-00.15-40-00.bus.G508
kitware-meva-training/2018-03-15/15/2018-03-15.15-15-01.15-20-01.school.G420
kitware-meva-training/2018-03-15/15/2018-03-15.15-15-01.15-20-01.admin.G329
kitware-meva-training/2018-03-15/15/2018-03-15.15-15-01.15-20-01.admin.G326
kitware-meva-training/2018-03-15/15/2018-03-15.15-15-00.15-20-01.school.G419
kitware-meva-training/2018-03-15/15/2018-03-15.15-00-01.15-05-01.admin.G329
kitware-meva-training/2018-03-15/15/2018-03-15.15-00-01.15-05-01.admin.G326
kitware-meva-training/2018-03-13/17/2018-03-13.17-40-00.17-45-00.bus.G508
kitware-meva-training/2018-03-13/17/2018-03-13.17-40-00.17-45-00.bus.G331
kitware-meva-training/2018-03-13/17/2018-03-13.17-35-00.17-40-00.bus.G508
kitware-meva-training/2018-03-13/17/2018-03-13.17-35-00.17-40-00.bus.G331
kitware-meva-training/2018-03-13/17/2018-03-13.17-30-01.17-35-01.school.G419
kitware-meva-training/2018-03-13/17/2018-03-13.17-30-00.17-35-00.school.G420
kitware/2018-03-11/16/2018-03-11.16-30-00.16-35-00.bus.G475
kitware/2018-03-11/16/2018-03-11.16-30-00.16-35-00.hospital.G476
kitware/2018-03-11/16/2018-03-11.16-15-00.16-20-00.hospital.G479
kitware/2018-03-11/11/2018-03-11.11-40-00.11-45-00.school.G474
LIST
}

intel() {
    local f
    for f in classroom face-demographics-walking face-demographics-walking-and-pause \
        head-pose-face-detection-female head-pose-face-detection-female-and-male \
        head-pose-face-detection-male one-by-one-person-detection people-detection \
        store-aisle-detection worker-zone-detection car-detection bottle-detection; do
        get "https://raw.githubusercontent.com/intel-iot-devkit/sample-videos/master/$f.mp4" "$dir/intel/$f.mp4"
    done
}

opencv() {
    get https://raw.githubusercontent.com/opencv/opencv/4.x/samples/data/vtest.avi "$dir/opencv/vtest.avi"
}

for set; do
    case $set in
        chokepoint | caviar | meva | intel | opencv) "$set" ;;
        *) usage ;;
    esac
done
echo "footage ready in $dir"
