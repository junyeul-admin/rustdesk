// OAMap add-on 0006: our build is not the official app.
// - No "new version" button pointing to the official download page
//   (main.dart runMobileApp -> checkUpdate()).
// App id / name / icon are in android build.gradle (gradle properties
// oamapAppId / oamapAppLabel), the server default in
// .github/oamap/set_server_defaults.py (GitHub secrets).
//
// Turn the update check back on: --dart-define=OAMAP_UPDATE_CHECK=true

import '../models/platform_model.dart';

const bool kOamapUpdateCheck =
    bool.fromEnvironment('OAMAP_UPDATE_CHECK', defaultValue: false);

// OAMap 0008: title on the phone home page (upstream shows the app name,
// "RustDesk"). The internal app name (config folders, protocol) is unchanged.
// Change at build time: --dart-define=OAMAP_APP_TITLE=...
const String kOamapAppTitle =
    String.fromEnvironment('OAMAP_APP_TITLE', defaultValue: 'OAMap 원격');

String oamapAppTitle(String upstream) =>
    kOamapAppTitle.isEmpty ? upstream : kOamapAppTitle;

// OAMap add-on 0024: "Enable recording session" (Settings) is off by default.
// Owner: upstream ships it on. Once per install we set the upstream option
// 'enable-record-session' to 'N'; the user can still turn it on in Settings
// and that choice is kept (the one-time mark stops us from setting it again).
// Turn off: --dart-define=OAMAP_RECORD_DEFAULT_OFF=false
const bool kOamapRecordDefaultOff =
    bool.fromEnvironment('OAMAP_RECORD_DEFAULT_OFF', defaultValue: true);
const String _kOamapRecordDoneKey = 'oamap-record-default-done';

Future<void> oamapRecordDefaultOff() async {
  if (!kOamapRecordDefaultOff) return;
  try {
    if (bind.mainGetLocalOption(key: _kOamapRecordDoneKey) == 'Y') return;
    await bind.mainSetOption(key: 'enable-record-session', value: 'N');
    await bind.mainSetLocalOption(key: _kOamapRecordDoneKey, value: 'Y');
  } catch (_) {}
}
