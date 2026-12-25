package dev.alexispurslane.folio;

/**
 * Pure UTF-16 / Unicode-scalar surrounding-text diff engine for Folio's Android InputConnection.
 *
 * <p>Computes minimal code-point-aligned deletions and insertions relative to Rust's active block
 * selection without splitting UTF-16 surrogate pairs, and handles the leading {@code '\n'} sentinel
 * used to detect Backspace at block offset 0.
 */
final class SurroundingDiff {
    interface MutationSink {
        void onReplace(int deleteBeforeChars, int deleteAfterChars, String text);
        void onMergePrev();
        void onInsertParagraphBreak();
    }

    static final class Result {
        final boolean mergePreviousBlock;
        final boolean hasReplace;
        final boolean replacesSelection;
        final boolean pureParagraphBreak;
        final int deleteBeforeChars;
        final int deleteAfterChars;
        final String insertedText;
        final int resultingRustCursorUtf16;

        private Result(
                boolean mergePreviousBlock,
                boolean hasReplace,
                boolean replacesSelection,
                boolean pureParagraphBreak,
                int deleteBeforeChars,
                int deleteAfterChars,
                String insertedText,
                int resultingRustCursorUtf16) {
            this.mergePreviousBlock = mergePreviousBlock;
            this.hasReplace = hasReplace;
            this.replacesSelection = replacesSelection;
            this.pureParagraphBreak = pureParagraphBreak;
            this.deleteBeforeChars = deleteBeforeChars;
            this.deleteAfterChars = deleteAfterChars;
            this.insertedText = insertedText;
            this.resultingRustCursorUtf16 = resultingRustCursorUtf16;
        }

        static Result noop(int cursorUtf16) {
            return new Result(false, false, false, false, 0, 0, "", cursorUtf16);
        }

        boolean isNoop() {
            return !mergePreviousBlock && !hasReplace && !pureParagraphBreak;
        }
    }

    private SurroundingDiff() {
    }

    /**
     * Clamps {@code rawUtf16} into {@code [0, s.length()]} and snaps back by 1 if it lands in the
     * middle of a UTF-16 surrogate pair.
     */
    static int snapToCodePointBoundary(String s, int rawUtf16) {
        int len = s.length();
        int idx = Math.max(0, Math.min(rawUtf16, len));
        if (idx > 0 && idx < len
                && Character.isLowSurrogate(s.charAt(idx))
                && Character.isHighSurrogate(s.charAt(idx - 1))) {
            idx -= 1;
        }
        return idx;
    }

    /**
     * Converts a UTF-16 code-unit offset in {@code s} into its corresponding UTF-8 byte offset.
     */
    static int utf16ToUtf8Offset(String s, int utf16Offset) {
        int limit = snapToCodePointBoundary(s, utf16Offset);
        int utf8Bytes = 0;
        int i = 0;
        while (i < limit) {
            int cp = Character.codePointAt(s, i);
            if (cp <= 0x7F) {
                utf8Bytes += 1;
            } else if (cp <= 0x7FF) {
                utf8Bytes += 2;
            } else if (cp <= 0xFFFF) {
                utf8Bytes += 3;
            } else {
                utf8Bytes += 4;
            }
            i += Character.charCount(cp);
        }
        return utf8Bytes;
    }

    /**
     * Normalizes {@code \r\n} and {@code \r} line endings to {@code \n}.
     */
    static String normalizeLineEndings(String raw) {
        if (raw == null || raw.isEmpty()) {
            return "";
        }
        if (raw.indexOf('\r') < 0) {
            return raw;
        }
        StringBuilder sb = new StringBuilder(raw.length());
        int len = raw.length();
        for (int i = 0; i < len; i++) {
            char ch = raw.charAt(i);
            if (ch == '\r') {
                sb.append('\n');
                if (i + 1 < len && raw.charAt(i + 1) == '\n') {
                    i++;
                }
            } else {
                sb.append(ch);
            }
        }
        return sb.toString();
    }

    private static int normalizeLineEndingsCursor(String raw, int rawCursor) {
        int clamped = Math.max(0, Math.min(rawCursor, raw.length()));
        if (raw.indexOf('\r') < 0) {
            return clamped;
        }
        int outPos = 0;
        for (int i = 0; i < clamped; i++) {
            char ch = raw.charAt(i);
            if (ch == '\r') {
                outPos++;
                if (i + 1 < raw.length() && raw.charAt(i + 1) == '\n') {
                    i++;
                }
            } else {
                outPos++;
            }
        }
        return outPos;
    }

    private static int commonPrefixUtf16(String a, int aEnd, String b, int bEnd) {
        int i = 0;
        while (i < aEnd && i < bEnd) {
            int cpA = Character.codePointAt(a, i);
            int cpB = Character.codePointAt(b, i);
            if (cpA != cpB) {
                break;
            }
            int step = Character.charCount(cpA);
            if (i + step > aEnd || i + step > bEnd) {
                break;
            }
            i += step;
        }
        return i;
    }

    private static int commonSuffixUtf16(String a, int aStart, String b, int bStart) {
        int ia = a.length();
        int ib = b.length();
        int suffix = 0;
        while (ia > aStart && ib > bStart) {
            int cpA = Character.codePointBefore(a, ia);
            int cpB = Character.codePointBefore(b, ib);
            if (cpA != cpB) {
                break;
            }
            int step = Character.charCount(cpA);
            if (ia - step < aStart || ib - step < bStart) {
                break;
            }
            ia -= step;
            ib -= step;
            suffix += step;
        }
        return suffix;
    }

    /**
     * Computes the surrounding-text delta transforming {@code (baseFull, baseSelStart..baseSelEnd)}
     * into {@code (newFull, newCursorUtf16)}.
     */
    static Result compute(
            String baseFull,
            int baseSelStart,
            int baseSelEnd,
            boolean baseHadLeadingSentinel,
            String newFull,
            int newCursorUtf16) {
        String safeBase = baseFull != null ? baseFull : "";
        String safeNew = newFull != null ? newFull : "";

        boolean baseStartsWithSentinel = baseHadLeadingSentinel && safeBase.startsWith("\n");
        if (baseStartsWithSentinel && !safeNew.startsWith("\n")) {
            String baseBody = safeBase.substring(1);
            String newBody = normalizeLineEndings(safeNew);
            int newBodyCur = normalizeLineEndingsCursor(safeNew, newCursorUtf16);
            if (newBody.equals(baseBody)) {
                return new Result(true, false, false, false, 0, 0, "", 0);
            }
            int selMin = snapToCodePointBoundary(
                    baseBody, Math.max(0, Math.min(baseSelStart, baseSelEnd) - 1));
            int selMax = snapToCodePointBoundary(
                    baseBody, Math.max(0, Math.max(baseSelStart, baseSelEnd) - 1));
            int newCur = snapToCodePointBoundary(newBody, newBodyCur);
            int commonPre = commonPrefixUtf16(baseBody, selMin, newBody, newCur);
            int commonSuf = commonSuffixUtf16(baseBody, selMax, newBody, newCur);
            int delBefore = Character.codePointCount(baseBody, commonPre, selMin);
            int delAfter = Character.codePointCount(baseBody, selMax, baseBody.length() - commonSuf);
            String inserted = newBody.substring(commonPre, newBody.length() - commonSuf);
            boolean replacesSelection = selMin != selMax;
            boolean hasBodyReplace = delBefore > 0 || delAfter > 0 || !inserted.isEmpty() || replacesSelection;
            return new Result(
                    true,
                    hasBodyReplace,
                    replacesSelection,
                    false,
                    delBefore,
                    delAfter,
                    inserted,
                    commonPre + inserted.length());
        }

        int prefixOffset = baseStartsWithSentinel ? 1 : 0;
        String baseBody = baseStartsWithSentinel ? safeBase.substring(1) : safeBase;
        String rawNewBody = (baseStartsWithSentinel && safeNew.startsWith("\n"))
                ? safeNew.substring(1)
                : safeNew;
        String newBody = normalizeLineEndings(rawNewBody);
        int rawNewBodyCursor = Math.max(0, newCursorUtf16 - prefixOffset);
        int newBodyCur = normalizeLineEndingsCursor(rawNewBody, rawNewBodyCursor);

        int selMin = snapToCodePointBoundary(
                baseBody, Math.max(0, Math.min(baseSelStart, baseSelEnd) - prefixOffset));
        int selMax = snapToCodePointBoundary(
                baseBody, Math.max(0, Math.max(baseSelStart, baseSelEnd) - prefixOffset));
        int newCur = snapToCodePointBoundary(newBody, newBodyCur);

        int commonPre = commonPrefixUtf16(baseBody, selMin, newBody, newCur);
        int commonSuf = commonSuffixUtf16(baseBody, selMax, newBody, newCur);
        int delBefore = Character.codePointCount(baseBody, commonPre, selMin);
        int delAfter = Character.codePointCount(baseBody, selMax, baseBody.length() - commonSuf);
        String inserted = newBody.substring(commonPre, newBody.length() - commonSuf);
        boolean replacesSelection = selMin != selMax;

        if (delBefore == 0 && delAfter == 0 && inserted.isEmpty() && !replacesSelection) {
            return Result.noop(prefixOffset + selMin);
        }

        int nextCursor = prefixOffset + commonPre + inserted.length();
        if (delBefore == 0 && delAfter == 0 && "\n".equals(inserted)) {
            return new Result(false, false, replacesSelection, true, 0, 0, "\n", nextCursor);
        }
        return new Result(
                false,
                true,
                replacesSelection,
                false,
                delBefore,
                delAfter,
                inserted,
                nextCursor);
    }

    /**
     * Emits Rust surrounding-edit callbacks in order for {@code diff}, splitting multi-line text
     * around {@code '\n'} into {@code onReplace} and {@code onInsertParagraphBreak} steps.
     */
    static void emitMutations(Result diff, MutationSink sink) {
        if (diff.pureParagraphBreak) {
            sink.onInsertParagraphBreak();
        } else if (diff.hasReplace) {
            if (diff.insertedText.indexOf('\n') >= 0) {
                String[] parts = diff.insertedText.split("\n", -1);
                String first = parts[0];
                if (diff.deleteBeforeChars > 0
                        || diff.deleteAfterChars > 0
                        || !first.isEmpty()
                        || diff.replacesSelection) {
                    sink.onReplace(diff.deleteBeforeChars, diff.deleteAfterChars, first);
                }
                for (int i = 1; i < parts.length; i++) {
                    sink.onInsertParagraphBreak();
                    if (!parts[i].isEmpty()) {
                        sink.onReplace(0, 0, parts[i]);
                    }
                }
            } else {
                sink.onReplace(diff.deleteBeforeChars, diff.deleteAfterChars, diff.insertedText);
            }
        }
        if (diff.mergePreviousBlock) {
            sink.onMergePrev();
        }
    }
}
