# Android release signing

The release APK is signed with a key that never enters the repository.

## Where the key lives
- `~/.config/gemvoice-release/android-release.p12`: PKCS12 keystore, EC P-384 key, alias `gemvoice`, mode 600.
- `~/.config/gemvoice-release/android-signing.properties` (mode 600): `storeFile`, `storePassword`, `keyAlias`, `keyPassword`.
- `GEMVOICE_ANDROID_SIGNING` can point at another properties file.
- `app/build.gradle.kts` reads that file. Without it `assembleRelease` still builds, unsigned.
- `.gitignore` refuses `*.jks`, `*.keystore`, `*.p12` and `signing.properties`.

## Creating the key (once)
The password is random and only ever goes into the properties file, never onto a command line or into a log:

```sh
umask 077
D=~/.config/gemvoice-release
P=$(openssl rand -base64 32 | tr -d '/+=\n' | cut -c1-32)
GV_KS_PASS="$P" keytool -genkeypair -storetype PKCS12 -keystore "$D/android-release.p12" \
  -alias gemvoice -keyalg EC -groupname secp384r1 -sigalg SHA384withECDSA -validity 10000 \
  -dname "CN=GemVoice, O=Thuong Tin Ho" -storepass:env GV_KS_PASS -keypass:env GV_KS_PASS
printf 'storeFile=%s\nstorePassword=%s\nkeyAlias=gemvoice\nkeyPassword=%s\n' \
  "$D/android-release.p12" "$P" "$P" > "$D/android-signing.properties"
unset P
```

PKCS12 uses one password for the store and the key. Back the two files up somewhere private: Android only installs an update signed with the same key, so a lost key means every user uninstalls (and pairs again).

## Building and checking
```sh
cd android
JAVA_HOME=/Library/Java/JavaVirtualMachines/temurin-17.jdk/Contents/Home ./gradlew assembleRelease
apksigner verify --print-certs app/build/outputs/apk/release/app-release.apk
```

The release signer's certificate SHA-256 is `05e7466de0c430d58770623573a39b09957736332edb0848deb0ca197ebd22ee`. Publish the APK as `GemVoice-<version>-android.apk` with a `.sha256` file beside it (`shasum -a 256`).

## Version
`versionName` follows `nsh.json`'s `version` and `versionCode` its `build`.

## Installing over a debug build
A debug build is signed with the local debug key, so the release APK cannot replace it: uninstall first (`adb -s <serial> uninstall --user 0 com.thuongtin.gemvoice`). That removes the pairing, which is sealed by a Keystore key that belongs to the app, so pair again from Settings > Phones.
