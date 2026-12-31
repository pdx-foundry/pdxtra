package pdxtra;

import com.intellij.openapi.application.ApplicationManager;
import com.intellij.openapi.diagnostic.Logger;
import com.intellij.openapi.util.TextRange;
import com.intellij.openapi.util.io.FileUtil;
import com.intellij.openapi.vfs.VirtualFile;
import com.intellij.platform.lsp.api.LspClient;
import com.intellij.platform.lsp.util.Lsp4jUtilKt;
import com.intellij.psi.PsiFile;
import java.io.IOException;
import java.net.URI;
import java.nio.file.*;
import java.util.*;
import java.util.concurrent.CompletableFuture;
import org.eclipse.lsp4j.*;
import org.eclipse.lsp4j.jsonrpc.messages.Either;
import org.eclipse.lsp4j.services.TextDocumentService;

/** Adapt definition results before IDEA can open a provider's physical file. */
final class Definitions {
    static final String PREFIX = "pdxtra-view:";
    private volatile Set<String> destinations = Set.of();

    // A result owns its URI until IDEA resolves it. Never reuse a previous lookup by path.
    private final Map<String, ReadOnlyTab> views = Collections.synchronizedMap(new WeakHashMap<>());

    void projectFiles(Set<String> paths) {
        destinations = Set.copyOf(paths);
    }

    ReadOnlyTab snapshot(String uri) {
        return views.get(uri);
    }

    CompletableFuture<Either<List<? extends Location>, List<? extends LocationLink>>> lookup(
        TextDocumentService service, DefinitionParams params
    ) {
        var project = destinations;
        var cancelled = new CompletableFuture<Void>();
        var first = service.definition(params);
        var result = first.thenComposeAsync(reply -> {
            if (reply == null || project != destinations || cancelled.isDone()) {
                return CompletableFuture.completedFuture(null);
            }

            var locations = links(reply);
            var external = readProviders(locations, project);
            if (external.isEmpty()) return CompletableFuture.completedFuture(reply);
            if (cancelled.isDone()) return CompletableFuture.completedFuture(null);

            // The server checks provider hashes. Discard locations that changed during the read.
            var verification = service.definition(params);
            cancelled.thenRun(() -> verification.cancel(true));
            return verification.thenApplyAsync(current -> {
                if (current == null || project != destinations || cancelled.isDone()) return null;
                var snapshots = new HashMap<String, Optional<String>>();
                external.forEach((uri, source) -> snapshots.put(uri, source.flatMap(this::snapshotIfUnchanged)));
                return Either.<List<? extends Location>, List<? extends LocationLink>>forRight(
                    verifiedLocations(locations, links(current), snapshots));
            });
        });
        result.whenComplete((reply, error) -> {
            if (result.isCancelled()) {
                first.cancel(true);
                cancelled.complete(null);
            }
        });
        return result;
    }

    record Match(Range origin, VirtualFile file, Range selection) {}

    static List<Match> resolve(PsiFile file, TextRange range) {
        if (ApplicationManager.getApplication().isDispatchThread()) return List.of();
        var source = file.getVirtualFile();
        var client = Navigation.client(file.getProject(), source);
        var doc = file.getViewProvider().getDocument();
        if (client == null || doc == null || range.getEndOffset() > doc.getTextLength()) return List.of();

        var position = Lsp4jUtilKt.getLsp4jPosition(doc, range.getStartOffset());
        // A PSI reference can outlive a change in the document or the project.
        return at(client, source, position, 1000).stream()
            .filter(match -> match.origin() == null || range.equals(Lsp4jUtilKt.getRangeInDocument(doc, match.origin())))
            .toList();
    }

    static List<Match> at(LspClient client, VirtualFile source, Position position, int timeout) {
        var params = new DefinitionParams(client.getDocumentIdentifier(source), position);
        var reply = client.sendRequestSync(timeout, server -> server.getTextDocumentService().definition(params));
        if (reply == null) return List.of();
        var matches = new ArrayList<Match>();
        for (var link : links(reply)) {
            var file = client.getDescriptor().findFileByUri(link.getTargetUri());
            if (file != null) matches.add(new Match(link.getOriginSelectionRange(), file, link.getTargetSelectionRange()));
        }
        return matches;
    }

    // Older servers send plain locations without a source range.
    static List<? extends LocationLink> links(Either<List<? extends Location>, List<? extends LocationLink>> reply) {
        if (reply.isRight()) return reply.getRight();
        return reply.getLeft().stream()
            .map(loc -> new LocationLink(loc.getUri(), loc.getRange(), loc.getRange(), null)).toList();
    }

    private static List<LocationLink> verifiedLocations(List<? extends LocationLink> original,
            List<? extends LocationLink> current, Map<String, Optional<String>> providers) {
        var valid = new HashSet<>(current);
        var verified = new ArrayList<LocationLink>();
        for (var target : original) {
            if (!valid.contains(target)) continue;
            var uri = target.getTargetUri();
            if (!providers.containsKey(uri)) {
                verified.add(target);
                continue;
            }

            providers.get(uri).ifPresent(view -> verified.add(new LocationLink(view,
                target.getTargetRange(), target.getTargetSelectionRange(), target.getOriginSelectionRange())));
        }
        return verified;
    }

    private record Source(Path path, String text) {}

    private Optional<String> snapshotIfUnchanged(Source source) {
        var path = source.path();
        String text = source.text();
        try {
            if (!Files.readString(path).equals(text)) return Optional.empty();
        } catch (IOException error) {
            Logger.getInstance(Definitions.class).warn("Cannot recheck definition " + path, error);
            return Optional.empty();
        }

        if (text.startsWith("\uFEFF")) text = text.substring(1);
        String view = PREFIX + UUID.randomUUID();
        views.put(view, new ReadOnlyTab(path.getFileName().toString(), path.toString(), text));
        return Optional.of(view);
    }

    private static Map<String, Optional<Source>> readProviders(List<? extends LocationLink> locations, Set<String> project) {
        var external = new HashMap<String, Optional<Source>>();
        for (var target : locations) {
            String uri = target.getTargetUri();
            if (external.containsKey(uri)) continue;
            try {
                var path = Path.of(URI.create(uri));
                if (project.contains(FileUtil.toSystemIndependentName(path.toString()))) continue;
                external.put(uri, Optional.of(new Source(path, Files.readString(path))));
            } catch (IOException | IllegalArgumentException | FileSystemNotFoundException error) {
                Logger.getInstance(Definitions.class).warn("Cannot read definition " + uri, error);
                external.put(uri, Optional.empty());
            }
        }
        return external;
    }
}
