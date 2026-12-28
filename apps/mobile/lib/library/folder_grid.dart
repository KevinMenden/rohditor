import 'package:material_ui/material_ui.dart';

import '../look/app_theme.dart';
import '../src/rust/api.dart';
import 'library_layout.dart';
import 'photo_thumbnail.dart';
import 'thumbnails.dart';

/// The subfolders of a folder, above its photos, where the [layout] has room for them.
class FolderGrid extends StatelessWidget {
  const FolderGrid({
    super.key,
    required this.folders,
    required this.layout,
    required this.thumbnails,
    required this.onOpen,
  });

  final List<Subfolder> folders;
  final FolderLayout layout;
  final Thumbnails thumbnails;

  /// Opens a folder, `null` while the user selects photos.
  final ValueChanged<Subfolder>? onOpen;

  @override
  Widget build(BuildContext context) {
    return SliverPadding(
      padding: FolderLayout.padding,
      sliver: SliverGrid.builder(
        gridDelegate: SliverGridDelegateWithFixedCrossAxisCount(
          crossAxisCount: layout.columns,
          crossAxisSpacing: FolderLayout.gap,
          mainAxisSpacing: FolderLayout.gap,
          mainAxisExtent: layout.tileHeight,
        ),
        itemCount: folders.length,
        itemBuilder: (_, index) {
          final folder = folders[index];
          final onOpen = this.onOpen;
          return FolderTile(
            key: ValueKey(folder.path),
            folder: folder,
            thumbnails: thumbnails,
            onOpen: onOpen == null ? null : () => onOpen(folder),
          );
        },
      ),
    );
  }
}

/// A folder in the library: its cover picture, its name and how many photos are in it.
class FolderTile extends StatelessWidget {
  const FolderTile({
    super.key,
    required this.folder,
    required this.thumbnails,
    required this.onOpen,
  });

  final Subfolder folder;
  final Thumbnails thumbnails;
  final VoidCallback? onOpen;

  @override
  Widget build(BuildContext context) {
    final count = photoCount(folder.photos);
    return Semantics(
      container: true,
      label: '${folder.name}, $count',
      button: true,
      enabled: onOpen != null,
      excludeSemantics: true,
      onTap: onOpen,
      child: GestureDetector(
        behavior: HitTestBehavior.opaque,
        onTap: onOpen,
        child: AnimatedOpacity(
          duration: motion(context),
          opacity: onOpen == null ? 0.4 : 1,
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Expanded(
                child: ClipRRect(
                  borderRadius: BorderRadius.circular(12),
                  child: ColoredBox(
                    color: AppColors.raised,
                    child: SizedBox.expand(child: _cover()),
                  ),
                ),
              ),
              SizedBox(
                height: FolderLayout.textHeight,
                // The height is fixed, so the text can only grow a little.
                child: MediaQuery.withClampedTextScaling(
                  maxScaleFactor: 1.2,
                  child: _text(count),
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }

  Widget _cover() {
    const none = Icon(
      Icons.folder_outlined,
      size: 40,
      color: AppColors.secondaryText,
    );
    final cover = folder.cover;
    if (cover == null) return none;
    return PhotoThumbnail(
      key: ValueKey((photoId(cover), thumbnails.version(cover))),
      photo: cover,
      thumbnails: thumbnails,
      fit: BoxFit.cover,
      empty: none,
    );
  }

  Widget _text(String count) => Column(
    mainAxisAlignment: MainAxisAlignment.center,
    crossAxisAlignment: CrossAxisAlignment.start,
    children: [
      Text(
        folder.name,
        maxLines: 1,
        overflow: TextOverflow.ellipsis,
        style: const TextStyle(fontSize: 15, fontWeight: FontWeight.w600),
      ),
      Text(
        count,
        maxLines: 1,
        style: const TextStyle(fontSize: 13, color: AppColors.secondaryText),
      ),
    ],
  );
}

/// [count] photos in words.
String photoCount(int count) => count == 1 ? '1 photo' : '$count photos';
