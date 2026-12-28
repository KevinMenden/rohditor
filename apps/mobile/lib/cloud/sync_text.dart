import 'package:material_ui/material_ui.dart';

import '../src/rust/api.dart';
import 'photo_sync.dart';

/// How far the sync is, in a few words.
String syncText(BuildContext context, PhotoSync sync) {
  if (sync.syncing) return 'Syncing…';
  final status = sync.status;
  final pending = status?.pending.length ?? 0;
  final waiting = switch (pending) {
    0 => null,
    1 => '1 photo waiting to sync',
    _ => '$pending photos waiting to sync',
  };
  if (sync.error != null) return waiting ?? 'Could not sync';
  return waiting ?? lastSyncText(context, status?.lastSuccess);
}

/// When the last sync was: the time today, or else the date.
String lastSyncText(BuildContext context, int? secondsSince1970) {
  if (secondsSince1970 == null) return 'Not synced yet';
  final time = DateTime.fromMillisecondsSinceEpoch(secondsSince1970 * 1000);
  final localizations = MaterialLocalizations.of(context);
  final text = DateUtils.isSameDay(time, DateTime.now())
      ? localizations.formatTimeOfDay(
          TimeOfDay.fromDateTime(time),
          alwaysUse24HourFormat: MediaQuery.alwaysUse24HourFormatOf(context),
        )
      : localizations.formatShortDate(time);
  return 'Last synced $text';
}

/// How often the phone let the app sync while it was not open.
String backgroundSyncText(int timesInLastDay) {
  final often = switch (timesInLastDay) {
    0 => 'not',
    1 => 'once',
    _ => '$timesInLastDay times',
  };
  return 'Background sync: $often in the last 24 hours';
}

/// Why a sidecar was not synced.
String skippedText(SkippedSidecar skipped) => switch (skipped.reason) {
  SyncSkipReason.damagedInCloud => 'The file in OneDrive cannot be read',
  SyncSkipReason.damagedHere => 'The file on this phone cannot be read',
  SyncSkipReason.tooManyChanges =>
    'Another device keeps changing it. The next sync tries again.',
};
