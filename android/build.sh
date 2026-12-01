#!/usr/bin/env bash
# APK'yi Gradle olmadan, yalnizca Android SDK araclariyla derler ve imzalar.
#   ./build.sh <surum>          ornek: ./build.sh 1.1.0
# Gerekenler: ANDROID_HOME (build-tools + platforms), JDK 17+,
#             KEYSTORE (PKCS12 dosya yolu) ve KEYSTORE_PASS ortam degiskenleri.
set -euo pipefail
cd "$(dirname "$0")"

VERSION="${1:?surum gerekli (ornek: 1.1.0)}"
IFS=. read -r MAJ MIN PAT <<<"$VERSION"
CODE=$(( MAJ * 10000 + MIN * 100 + PAT ))
MIN_SDK=30
TARGET_SDK=34

SDK="${ANDROID_HOME:-${ANDROID_SDK_ROOT:?ANDROID_HOME tanimli degil}}"
BT="$(ls -d "$SDK"/build-tools/*/ | sort -V | tail -1)"
PLATFORM=""
for v in 35 34 36; do
  if [ -f "$SDK/platforms/android-$v/android.jar" ]; then PLATFORM="$SDK/platforms/android-$v/android.jar"; break; fi
done
[ -n "$PLATFORM" ] || PLATFORM="$(ls "$SDK"/platforms/android-*/android.jar | sort -V | tail -1)"
echo "build-tools: $BT"
echo "platform   : $PLATFORM"
echo "surum      : $VERSION (kod $CODE)"

rm -rf build
mkdir -p build/gen build/classes build/dex

"${BT}aapt2" compile --dir res -o build/res.zip
"${BT}aapt2" link -o build/app.unaligned.apk -I "$PLATFORM" \
  --manifest AndroidManifest.xml --java build/gen \
  --min-sdk-version "$MIN_SDK" --target-sdk-version "$TARGET_SDK" \
  --version-code "$CODE" --version-name "$VERSION" \
  build/res.zip

find src build/gen -name '*.java' > build/sources.txt
javac --release 11 -Xlint:-options -classpath "$PLATFORM" -d build/classes @build/sources.txt

find build/classes -name '*.class' > build/classes.txt
"${BT}d8" --release --min-api "$MIN_SDK" --lib "$PLATFORM" --output build/dex @build/classes.txt

( cd build/dex && zip -q -X ../app.unaligned.apk classes.dex )
"${BT}zipalign" -f -p 4 build/app.unaligned.apk build/app.aligned.apk

"${BT}apksigner" sign --ks "${KEYSTORE:?KEYSTORE tanimli degil}" --ks-type PKCS12 \
  --ks-pass env:KEYSTORE_PASS --ks-key-alias uk \
  --out build/uzaktan-kontrol.apk build/app.aligned.apk
"${BT}apksigner" verify --verbose --print-certs build/uzaktan-kontrol.apk | head -12
ls -l build/uzaktan-kontrol.apk
