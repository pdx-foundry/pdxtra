package pdxtra;

import com.intellij.openapi.diagnostic.Logger;
import com.intellij.openapi.util.io.FileUtil;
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
            if (reply == null || reply.isRight() || project != destinations || cancelled.isDone()) {
                return CompletableFuture.completedFuture(null);
            }

            var locations = reply.getLeft();
            var external = readProviders(locations, project);
            if (external.isEmpty()) return CompletableFuture.completedFuture(reply);
            if (cancelled.isDone()) return CompletableFuture.completedFuture(null);

            // The server checks provider hashes. Discard locations that changed during the read.
            var verification = service.definition(params);
            cancelled.thenRun(() -> verification.cancel(true));
            return verification.thenApplyAsync(current -> {
                if (current == null || current.isRight() || project != destinations || cancelled.isDone()) return null;
                var snapshots = new HashMap<String, Optional<String>>();
                external.forEach((uri, source) -> snapshots.put(uri, source.flatMap(this::snapshotIfUnchanged)));
                return Either.<List<? extends Location>, List<? extends LocationLink>>forLeft(
                    verifiedLocations(locations, current.getLeft(), snapshots));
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

    private static List<Location> verifiedLocations(List<? extends Location> original,
            List<? extends Location> current, Map<String, Optional<String>> providers) {
        var valid = new HashSet<>(current);
        var verified = new ArrayList<Location>();
        for (var target : original) {
            if (!valid.contains(target)) continue;
            var uri = target.getUri();
            if (!providers.containsKey(uri)) {
                verified.add(target);
                continue;
            }

            providers.get(uri).ifPresent(view -> verified.add(new Location(view, target.getRange())));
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

    private static Map<String, Optional<Source>> readProviders(List<? extends Location> locations, Set<String> project) {
        var external = new HashMap<String, Optional<Source>>();
        for (var target : locations) {
            String uri = target.getUri();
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
