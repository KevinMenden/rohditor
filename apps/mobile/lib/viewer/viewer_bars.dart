import 'package:material_ui/material_ui.dart';

import '../edit/adjustment_format.dart';
import '../look/app_theme.dart';
import '../look/round_button.dart';
import '../src/rust/api.dart';

const _barHeight = 52.0;

/// Above the photo: the way back, the photo's name with its [place] among the others, and [trailing]
/// at the end.
class ViewerTopBar extends StatelessWidget {
  const ViewerTopBar({
    super.key,
    required this.name,
    this.place,
    this.trailing,
  });

  final String name;
  final String? place;
  final Widget? trailing;

  @override
  Widget build(BuildContext context) {
    return Container(
      height: _barHeight,
      padding: const EdgeInsets.symmetric(horizontal: 12),
      child: NavigationToolbar(
        leading: Center(
          widthFactor: 1,
          child: RoundButton(
            icon: const Icon(Icons.arrow_back_ios_new),
            tooltip: MaterialLocalizations.of(context).backButtonTooltip,
            onPressed: () => Navigator.of(context).maybePop(),
          ),
        ),
        // Two larger lines do not fit into the bar.
        middle: MediaQuery.withClampedTextScaling(
          maxScaleFactor: 1.2,
          child: Column(
            mainAxisSize: MainAxisSize.min,
            children: [
              Text(
                name,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: const TextStyle(
                  fontSize: 16,
                  fontWeight: FontWeight.w600,
                ),
              ),
              if (place case final place?)
                Text(
                  place,
                  style: const TextStyle(
                    fontSize: 12,
                    color: AppColors.secondaryText,
                  ),
                ),
            ],
          ),
        ),
        trailing: trailing == null
            ? null
            : Center(widthFactor: 1, child: trailing),
      ),
    );
  }
}

/// Above the photo while it is edited.
class EditTopBar extends StatelessWidget {
  const EditTopBar({
    super.key,
    required this.edit,
    required this.chosen,
    required this.onUndo,
    required this.onRedo,
    required this.onReset,
    required this.onResetAll,
    required this.onDone,
  });

  final EditState edit;
  final Adjustment chosen;
  final VoidCallback onUndo;
  final VoidCallback onRedo;

  /// Resets the [chosen] adjustment.
  final VoidCallback onReset;
  final VoidCallback onResetAll;
  final VoidCallback onDone;

  @override
  Widget build(BuildContext context) {
    final state = edit.adjustments.firstWhere(
      (state) => state.adjustment == chosen,
    );
    final anyChanged = edit.adjustments.any((state) => state.changed);
    return Container(
      height: _barHeight,
      padding: const EdgeInsets.symmetric(horizontal: 12),
      child: Row(
        children: [
          RoundButton(
            icon: const Icon(Icons.undo_rounded),
            tooltip: 'Undo',
            onPressed: edit.canUndo ? onUndo : null,
          ),
          const SizedBox(width: 8),
          RoundButton(
            icon: const Icon(Icons.redo_rounded),
            tooltip: 'Redo',
            onPressed: edit.canRedo ? onRedo : null,
          ),
          const Spacer(),
          PopupMenuButton<VoidCallback>(
            icon: const Icon(Icons.more_horiz),
            tooltip: 'More',
            onSelected: (action) => action(),
            itemBuilder: (_) => [
              PopupMenuItem(
                value: onReset,
                enabled: state.changed,
                child: Text('Reset ${state.name}'),
              ),
              PopupMenuItem(
                value: onResetAll,
                enabled: anyChanged,
                child: const Text('Reset all'),
              ),
            ],
          ),
          TextButton(
            onPressed: onDone,
            child: const Text(
              'Done',
              style: TextStyle(fontSize: 17, fontWeight: FontWeight.w600),
            ),
          ),
        ],
      ),
    );
  }
}

/// What can be done with the photo: share it, and edit it as the main action.
class ViewerActions extends StatelessWidget {
  const ViewerActions({
    super.key,
    required this.onShare,
    required this.onEdit,
    this.small = false,
  });

  /// `null` while the photo is being shared.
  final VoidCallback? onShare;

  /// `null` for a photo that cannot be edited, which has no button for it.
  final VoidCallback? onEdit;

  /// For the top bar of a phone held sideways.
  final bool small;

  @override
  Widget build(BuildContext context) {
    final height = small ? 40.0 : 48.0;
    return Row(
      mainAxisSize: MainAxisSize.min,
      spacing: 12,
      children: [
        RoundButton(
          icon: Icon(Icons.adaptive.share),
          tooltip: 'Share',
          onPressed: onShare,
          size: height,
        ),
        if (onEdit != null)
          FilledButton(
            onPressed: onEdit,
            style: FilledButton.styleFrom(
              minimumSize: Size(small ? 72 : 112, height),
            ),
            child: const Text('Edit'),
          ),
      ],
    );
  }
}
