# Holon for Android

One app that carries holon inside it: it runs the server on the phone, in the background, and
shows the editor. Nothing else to install: no Termux, no terminal. Android 7 or newer, on an
arm64 phone (nearly every phone since 2017).

## Installing

Download `holon-android.apk` (from a release, or from a run of the `android` workflow) on the
phone and open it. Android asks once whether the app you downloaded it with may install apps.

The first time it opens, the editor asks for a setup code to make you the phone's admin. The app
shows that code in a strip above the editor: tap it to copy.

## How it works

- **holon itself** is the same program a computer runs, built for `aarch64-linux-android` by
  `.github/workflows/android.yml`, and packed in the APK as `lib/arm64-v8a/libholon.so`. Android
  unpacks native libraries into the app's own read-only folder, the one place Android 10 and
  newer let an app start a program from; a program downloaded into the app's storage would be
  refused.
- **`EngineService`** runs `holon serve --at 127.0.0.1:PORT` as a foreground service, so flows
  keep answering and their clocks keep firing while the app is closed or the screen is off (it
  holds a wake lock while holon runs). Its notification says it runs, and stops it. PORT is
  picked the first time, from those free then, and kept: every app on the phone shares
  127.0.0.1, so 7420 may be another holon's (one in Termux), and the editor keeps its sign-in per
  address, so the port can't change after.
- **`MainActivity`** shows the editor at `http://127.0.0.1:PORT` in a web view once holon answers,
  and what holon wrote if it stops. Links to anything else open in the phone's browser.
- Everything holon keeps (flows, deployments, run records, keys, secrets) is in the app's
  private storage, and goes when the app is uninstalled.

A deployed flow answers on its own port on `127.0.0.1`, as on a computer: other apps on the phone
can call it; nothing off the phone can. Two holons on one phone (this app and one in Termux) can't
deploy flows on the same port: the second deploy says the port is taken.

## Building

The workflow does it; by hand, with the Android SDK and NDK:

    # holon for the phone, as android.yml builds it (the editor built in first: see there)
    cargo build --profile dist -p holon --features embed-editor --target aarch64-linux-android
    mkdir -p android/app/src/main/jniLibs/arm64-v8a
    cp target/aarch64-linux-android/dist/holon android/app/src/main/jniLibs/arm64-v8a/libholon.so
    cd android && ./gradlew assembleRelease

## Signing

Android installs an update only if it's signed with the same key as the app it replaces. Without
a release key, each build is signed with the build machine's own debug key, so a newer build
won't install over an older one: uninstalling the old one first deletes what holon kept.

The workflow signs with a release key when the repository has these secrets:
`HOLON_ANDROID_KEYSTORE` (the keystore, base64), `HOLON_ANDROID_KEYSTORE_PASSWORD`,
`HOLON_ANDROID_KEY_ALIAS` and `HOLON_ANDROID_KEY_PASSWORD`. A release carries the app only then.
Keep a copy of the keystore somewhere safe: without it, no update can ever install over the apps
signed with it.

## Not yet

- Files the editor downloads (a flow's text, exported runs) aren't saved: the web view doesn't
  take them yet. Opening a file in the editor works.
- Android may still stop background apps on some phones' battery settings; if flows stop while
  the phone sleeps, set Holon's battery use to "Unrestricted".
