package pdxtra;

import com.intellij.openapi.application.ApplicationManager;
import com.intellij.openapi.util.Key;
import com.intellij.openapi.util.TextRange;
import com.intellij.platform.lsp.util.Lsp4jUtilKt;
import com.intellij.psi.PsiFile;
import com.intellij.psi.util.CachedValue;
import com.intellij.psi.util.CachedValueProvider;
import com.intellij.psi.util.CachedValuesManager;
import com.intellij.psi.util.PsiModificationTracker;
import java.util.Collections;
import java.util.Comparator;
import java.util.NavigableSet;
import java.util.TreeSet;

/**
 * IDEA asks about references at many offsets during identifier highlighting.
 * Fetch source ranges once per file revision. Only resolve destinations on demand.
 */
final class ReferenceRanges {
    private static final Key<CachedValue<ReferenceRanges>> CACHE = Key.create("pdxtra.referenceRanges");
    private static final ReferenceRanges EMPTY = new ReferenceRanges();
    private final NavigableSet<TextRange> ranges = new TreeSet<>(
        Comparator.comparingInt(TextRange::getStartOffset).thenComparingInt(TextRange::getEndOffset));
    private int longest;

    static ReferenceRanges of(PsiFile file) {
        var cache = file.getUserData(CACHE);
        var current = cache == null ? null : cache.getUpToDateOrNull();
        if (current != null) return current.get();
        if (ApplicationManager.getApplication().isDispatchThread() || !file.isPhysical()) return EMPTY;
        var workspace = file.getProject().getServiceIfCreated(Workspace.class);
        if (workspace == null || file.getVirtualFile() == null || !workspace.selected(file.getVirtualFile())) return EMPTY;
        return CachedValuesManager.getManager(file.getProject()).getCachedValue(file, CACHE,
            () -> CachedValueProvider.Result.create(load(file), PsiModificationTracker.MODIFICATION_COUNT,
                workspace.revision), false);
    }

    private static ReferenceRanges load(PsiFile file) {
        var source = file.getVirtualFile();
        var client = Navigation.client(file.getProject(), source);
        if (client == null || !(client.getDescriptor() instanceof Session session) || !session.referenceRanges) return EMPTY;
        var doc = file.getViewProvider().getDocument();
        if (doc == null) return EMPTY;
        var request = client.getDocumentIdentifier(source);
        var origins = client.sendRequestSync(1000, server -> ((Session.Server) server).referenceRanges(request));
        if (origins == null) return EMPTY;
        var result = new ReferenceRanges();
        for (var origin : origins) {
            var range = Lsp4jUtilKt.getRangeInDocument(doc, origin);
            if (range == null || range.isEmpty()) continue;
            result.ranges.add(range);
            result.longest = Math.max(result.longest, range.getLength());
        }
        return result;
    }

    NavigableSet<TextRange> within(TextRange element) {
        if (ranges.isEmpty()) return Collections.emptyNavigableSet();
        return ranges.subSet(TextRange.from(element.getStartOffset(), 0), true,
            TextRange.from(element.getEndOffset(), 0), false);
    }

    TextRange at(int offset) {
        if (ranges.isEmpty() || offset < 0) return null;
        // A substitution and the surrounding text can both be references.
        // Use the shortest range, as the compiler does for definition links.
        TextRange best = null;
        var before = ranges.headSet(TextRange.from(offset + 1, 0), false);
        for (var range : before.descendingSet()) {
            if (offset - range.getStartOffset() >= longest) break;
            if (range.contains(offset) && (best == null || range.getLength() < best.getLength())) best = range;
        }
        return best;
    }
}
