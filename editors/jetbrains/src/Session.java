package pdxtra;

import com.google.gson.Gson;
import com.google.gson.JsonObject;
import com.google.gson.JsonPrimitive;
import com.intellij.execution.ExecutionException;
import com.intellij.execution.configurations.GeneralCommandLine;
import com.intellij.execution.process.BaseProcessHandler;
import com.intellij.openapi.application.ApplicationManager;
import com.intellij.openapi.diagnostic.Logger;
import com.intellij.openapi.fileEditor.FileDocumentManager;
import com.intellij.openapi.util.Key;
import com.intellij.openapi.util.io.FileUtil;
import com.intellij.openapi.vfs.VfsUtilCore;
import com.intellij.openapi.vfs.VirtualFile;
import com.intellij.platform.lsp.api.*;
import com.intellij.platform.lsp.api.customization.LspCustomization;
import java.io.IOException;
import java.lang.ref.WeakReference;
import java.lang.reflect.InvocationTargetException;
import java.lang.reflect.Proxy;
import java.nio.file.Path;
import java.util.*;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.CompletionException;
import org.eclipse.lsp4j.*;
import org.eclipse.lsp4j.jsonrpc.ResponseErrorException;
import org.eclipse.lsp4j.jsonrpc.messages.ResponseErrorCode;
import org.eclipse.lsp4j.jsonrpc.services.JsonNotification;
import org.eclipse.lsp4j.jsonrpc.services.JsonRequest;
import org.eclipse.lsp4j.services.LanguageServer;
import org.eclipse.lsp4j.services.TextDocumentService;

/** One compiler process and its selected files for a trusted mod project. */
public final class Session extends ProjectWideLspClientDescriptor implements LspServerListener {
    private final Workspace workspace;
    private final Path root;
    final String executable;
    private final ManagedServer.Copy managed;
    private final boolean marked;
    private final boolean plain;
    private final LspCustomization customization;
    private volatile boolean accepted;
    volatile boolean referenceRanges;
    volatile boolean documentation;
    final TexturePreviews previews = new TexturePreviews();
    private volatile Client client;
    private final Definitions definitions = new Definitions();
    private record SavedRevision(long stamp, WeakReference<ReadOnlyTab> view) {}
    private static final Key<SavedRevision> SAVED = Key.create("pdxtra.savedRevision");

    public interface Server extends LanguageServer {
        @JsonRequest("pdxtra/referenceRanges")
        CompletableFuture<List<Range>> referenceRanges(TextDocumentIdentifier file);

        @JsonRequest("pdxtra/documentation")
        CompletableFuture<Documentation.Content> documentation(TextDocumentPositionParams position);

        @JsonRequest("pdxtra/completionDocumentation")
        CompletableFuture<Documentation.Content> completionDocumentation(JsonObject image);
    }

    @Override
    public Class<Server> getLsp4jServerClass() {
        return Server.class;
    }

    @Override
    public ClientCapabilities getClientCapabilities() {
        var capabilities = super.getClientCapabilities();
        // IDEA adjusts cached colors as the document changes. A workspace
        // refresh clears them before the replacement tokens arrive.
        var tokens = capabilities.getWorkspace().getSemanticTokens();
        if (tokens != null) tokens.setRefreshSupport(false);
        capabilities.getTextDocument().getDefinition().setLinkSupport(true);
        // Dynamic definition clients receive all project destinations, even
        // when plain files are excluded from document synchronization.
        if (!plain) capabilities.getTextDocument().getDefinition().setDynamicRegistration(true);
        return capabilities;
    }

    @Override
    public VirtualFile findFileByUri(String uri) {
        if (uri.startsWith(Definitions.PREFIX)) return definitions.snapshot(uri);
        var file = super.findFileByUri(uri);
        if (plain || file == null || workspace.selected(file) ||
                !FileDocumentManager.getInstance().isFileModified(file)) return file;

        // Unsynced destinations have server ranges in the saved revision.
        long stamp = file.getModificationStamp();
        var cached = file.getUserData(SAVED);
        if (cached != null && cached.stamp() == stamp) {
            var view = cached.view().get();
            if (view != null) return view;
        }

        try {
            var saved = new ReadOnlyTab(file.getName() + " (saved)", file.getPath(),
                VfsUtilCore.loadText(file));
            saved.setOriginalFile(file);
            file.putUserData(SAVED, new SavedRevision(stamp, new WeakReference<>(saved)));
            return saved;
        } catch (IOException error) {
            Logger.getInstance(Session.class).warn("Cannot load " + file, error);
            return null;
        }
    }

    @Override
    public LspCustomization getLspCustomization() {
        return customization;
    }

    Session(Workspace workspace, Path root, boolean marked, ManagedServer.Copy managed) {
        super(workspace.project, "PDXtra");
        this.workspace = workspace;
        this.root = root;
        this.marked = marked;
        executable = managed == null ? workspace.explicitPath() : managed.path().toString();
        this.managed = managed;
        plain = workspace.plain();
        customization = new EditorFeatures(this, workspace);
    }

    @Override
    public GeneralCommandLine createCommandLine() {
        return new GeneralCommandLine(executable).withWorkDirectory(root.toFile());
    }

    @Override
    public BaseProcessHandler<?> startServerProcess() throws ExecutionException {
        if (managed != null) {
            try {
                managed.verify();
            } catch (IOException error) {
                if (workspace.session == this) workspace.recover("", "Cannot verify " + executable + ". " + error.getMessage());
                throw new ExecutionException(error);
            }
        }
        if (workspace.session != this || (managed != null && !workspace.explicitPath().isEmpty())) {
            throw new ExecutionException("Server selection changed");
        }
        workspace.status = "Starting " + executable;
        try {
            return super.startServerProcess();
        } catch (ExecutionException error) {
            workspace.failure("Cannot start " + executable + ". " + error.getMessage());
            throw error;
        }
    }

    @Override
    public boolean isSupportedFile(VirtualFile file) {
        return accepted && workspace.session == this && workspace.selected(file);
    }

    @Override
    public Object createInitializationOptions() {
        return Map.of("workspaceIsProjectRoot", true, "plainGameFiles", plain,
            "hidesByteOrderMark", true, "projectFiles", true, "referenceRanges", true, "documentation", true);
    }

    @Override
    public LspServerListener getLspServerListener() {
        return this;
    }

    // Validate before the built-in client sends initialized or accepts document traffic.
    LanguageServer wrap(LanguageServer server) {
        var service = server.getTextDocumentService();
        var documents = (TextDocumentService) Proxy.newProxyInstance(TextDocumentService.class.getClassLoader(),
            new Class<?>[]{TextDocumentService.class}, (proxy, method, args) -> {
                if (method.getName().equals("definition")) {
                    return cancellable(definitions.lookup(service, (DefinitionParams) args[0]));
                }
                var reply = invoke(service, method, args);
                return reply instanceof CompletableFuture<?> request ? cancellable(request) : reply;
            });
        return (Server) Proxy.newProxyInstance(Server.class.getClassLoader(),
            new Class<?>[]{Server.class}, (proxy, method, args) -> {
                if (method.getName().equals("initialize")) {
                    return server.initialize((InitializeParams) args[0]).thenApply(this::finishInitialization);
                }
                if (method.getName().equals("getTextDocumentService")) return documents;
                var reply = invoke(server, method, args);
                return method.getDeclaringClass() == Server.class && reply instanceof CompletableFuture<?> request
                    ? cancellable(request) : reply;
            });
    }

    // pdx-lsp cancels queries when an edit invalidates their snapshot. IDEA
    // treats an exceptional LSP response as a plugin error, even for -32801.
    private static <T> CompletableFuture<T> cancellable(CompletableFuture<T> request) {
        var result = new CompletableFuture<T>();
        request.whenComplete((reply, error) -> {
            if (error == null) {
                result.complete(reply);
                return;
            }
            var cause = error instanceof CompletionException ? error.getCause() : error;
            if (cause instanceof ResponseErrorException response) {
                int code = response.getResponseError().getCode();
                if (code == ResponseErrorCode.ContentModified.getValue()
                        || code == ResponseErrorCode.RequestCancelled.getValue()) {
                    result.cancel(false);
                    return;
                }
            }
            result.completeExceptionally(error);
        });
        result.whenComplete((reply, error) -> {
            if (result.isCancelled()) request.cancel(true);
        });
        return result;
    }

    private static Object invoke(Object service, java.lang.reflect.Method method, Object[] args) throws Throwable {
        try {
            return method.invoke(service, args);
        } catch (InvocationTargetException error) {
            throw error.getCause();
        }
    }

    private InitializeResult finishInitialization(InitializeResult result) {
        if (workspace.session != this) throw new java.util.concurrent.CancellationException();
        var info = result.getServerInfo();
        workspace.version = info == null ? "unknown" : info.getVersion();
        var experimental = new Gson().toJsonTree(result.getCapabilities().getExperimental());
        var capabilities = experimental.isJsonObject() ? experimental.getAsJsonObject() : new JsonObject();
        var protocol = capabilities.get("pdxtraProtocolVersion");
        if (!new JsonPrimitive(1).equals(protocol) ||
            (!marked && !new JsonPrimitive(true).equals(capabilities.get("workspaceIsProjectRoot"))) ||
            !new JsonPrimitive(true).equals(capabilities.get("projectFiles"))) {
            workspace.failure("Incompatible pdx-lsp " + workspace.version + " at " + executable +
                ". Requires protocol 1 and project file selection. Installed protocol " +
                (protocol == null ? "unknown" : protocol) + ".");
            throw new IllegalStateException(workspace.status);
        }
        // IDEA 261 checks only static support for Go to Declaration. The
        // projectFiles selection below enforces the server's dynamic selectors.
        if (!plain) result.getCapabilities().setDefinitionProvider(true);
        referenceRanges = new JsonPrimitive(true).equals(capabilities.get("referenceRanges"));
        documentation = new JsonPrimitive(true).equals(capabilities.get("documentation"));
        accepted = true;
        return result;
    }

    @Override
    public void serverStopped(boolean unexpected) {
        if (workspace.session != this) return;
        if (accepted) workspace.status = "Stopped " + executable;
        accepted = false;
        definitions.projectFiles(Set.of());
        later(() -> workspace.selectFiles(Set.of()));
    }

    private void later(Runnable task) {
        ApplicationManager.getApplication().invokeLater(() -> {
            if (!getProject().isDisposed() && workspace.session == this) task.run();
        });
    }

    @Override
    public Lsp4jClient createLsp4jClient(LspServerNotificationsHandler handler) {
        client = new Client(handler);
        return client;
    }

    void refreshScopeHints() {
        if (client != null) client.refreshInlayHints();
    }

    public final class Client extends Lsp4jClient {
        Client(LspServerNotificationsHandler handler) {
            super(handler);
        }

        @JsonNotification("pdxtra/projectFiles")
        public void files(JsonObject params) {
            var paths = new HashSet<String>();
            for (var path : params.getAsJsonArray("paths")) paths.add(FileUtil.toSystemIndependentName(path.getAsString()));
            definitions.projectFiles(paths);
            if (!plain) paths.removeIf(path -> !path.endsWith(".pdx") && !path.endsWith("/pdx.toml"));
            later(() -> {
                if (!accepted) return;
                workspace.selectFiles(paths);
                ProjectDocuments.refresh(workspace, Session.this);
            });
        }

        @JsonNotification("pdxtra/status")
        public void status(JsonObject params) {
            later(() -> {
                if (!accepted) return;
                workspace.status = formatStatus(params);
                workspace.revision.incModificationCount();
                // Loading rules or dependencies can change colors without a PSI edit.
                if (!workspace.paths.isEmpty() && workspace.semanticColors()) refreshSemanticTokens();
            });
        }
    }

    static String formatStatus(JsonObject params) {
        String rules = "unavailable";
        if (params.has("rules") && params.get("rules").isJsonObject()) {
            var selection = params.getAsJsonObject("rules");
            rules = selection.get("revision").getAsString();
            if (selection.has("pinned")) rules += selection.get("pinned").getAsBoolean() ? " (pinned)" : " (bundled)";
            if (selection.get("overrides").getAsBoolean()) rules += " with overrides";
        }
        var warnings = new StringBuilder();
        if (params.has("warnings")) {
            for (var warning : params.getAsJsonArray("warnings")) warnings.append("\n").append(warning.getAsString());
        }
        return (params.get("reduced").getAsBoolean() ? "Reduced" : "Full") +
            " checks. " + params.get("reason").getAsString() + "\nRules " + rules +
            (params.has("gameVersion") && params.get("gameVersion").isJsonPrimitive() ? "\nStellaris " + params.get("gameVersion").getAsString() : "") + warnings;
    }
}
