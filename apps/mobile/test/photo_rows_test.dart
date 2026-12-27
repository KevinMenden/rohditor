import 'package:flutter_test/flutter_test.dart';
import 'package:rohditor_mobile/library/photo_rows.dart';

void main() {
  const width = 390.0;
  const gap = 3.0;

  List<PhotoRow> rows(List<double> aspectRatios) => photoRows(
    aspectRatios: aspectRatios,
    width: width,
    targetHeight: 130,
    gap: gap,
  );

  double fullWidth(PhotoRow row) =>
      row.widths.reduce((a, b) => a + b) + gap * (row.widths.length - 1);

  test('rows fill the width with whole photos in order', () {
    final aspects = [
      for (var i = 0; i < 50; i++) [1.5, 2 / 3, 1.5, 1.0, 16 / 9][i * 7 % 5],
    ];
    final found = rows(aspects);
    var next = 0;
    for (final row in found) {
      expect(row.first, next);
      for (final photoWidth in row.widths) {
        expect(photoWidth / row.height, closeTo(aspects[next], 1e-9));
        next++;
      }
      if (row != found.last) {
        expect(fullWidth(row), closeTo(width, 1e-6));
        expect(row.height, inInclusiveRange(90, 190));
      }
    }
    expect(next, aspects.length);
    expect(found.last.height, lessThanOrEqualTo(130));
  });

  test('a panorama gets a row of its own', () {
    final found = rows([1.5, 8, 1.5, 1.5]);
    expect(found.map((row) => row.widths.length), [1, 1, 2]);
    expect(found[1].widths.single, closeTo(width, 1e-9));
    expect(found[1].height, closeTo(width / 8, 1e-9));
  });

  test('a single photo is not blown up', () {
    final row = rows([1.5]).single;
    expect(row.height, 130);
    expect(row.widths.single, closeTo(195, 1e-9));
    expect(rows([]), isEmpty);
  });
}
