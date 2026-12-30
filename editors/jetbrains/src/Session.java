package pdxtra;

import com.google.gson.*;
import com.intellij.execution.ExecutionException;
import com.intellij.execution.configurations.GeneralCommandLine;
import com.intellij.execution.process.BaseProcessHandler;
import com.intellij.openapi.application.ApplicationManager;
import com.intellij.openapi.vfs.VirtualFile;
import com.intellij.openapi.vfs.VfsUtilCore;
import com.intellij.openapi.diagnostic.Logger;
import com.intellij.openapi.util.Key;
import java.io.IOException;
import java.lang.ref.WeakReference;
import com.intellij.openapi.file.exclude.OverrideFileTypeManager;
import com.intellij.openapi.fileEditor.FileDocumentManager;
import com.intellij.psi.PsiFile;
import com.intellij.openapi.fileEditor.FileEditorManager;
import com.intellij.openapi.util.io.FileUtil;
import com.intellij.platform.lsp.api.*;
import com.intellij.platform.lsp.impl.LspClientImpl;
import com.intellij.platform.lsp.api.customization.*;
import com.intellij.navigation.NavigationItem;
import org.eclipse.lsp4j.services.TextDocumentService;
import org.eclipse.lsp4j.*;
import org.eclipse.lsp4j.jsonrpc.services.JsonNotification;
import org.eclipse.lsp4j.services.LanguageServer;
import java.lang.reflect.InvocationTargetException;
import java.lang.reflect.Proxy;
import java.nio.file.Path;
import java.util.*;

public final class Session extends ProjectWideLspClientDescriptor implements LspServerListener {
    private final Workspace workspace;
    private final Path root;
    final String executable;
    private final ManagedServer.Copy managed;
    private final boolean marked;
    private final boolean plain;
    private final boolean semanticColors;
    private volatile boolean accepted;
    private volatile Client client;
    private final Definitions definitions = new Definitions();
    private record SavedRevision(long stamp, WeakReference<ReadOnlyTab> view) {}
    private static final Key<SavedRevision> SAVED = Key.create("pdxtra.savedRevision");

    @Override
    public ClientCapabilities getClientCapabilities() {
        var capabilities = super.getClientCapabilities();
        capabilities.getTextDocument().getDefinition().setLinkSupport(false);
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

    private final LspCustomization navigation = new LspCustomization() {
        private final LspRenameSupport rename = new LspRenameSupport() {
            @Override
            public boolean shouldRunRename(PsiFile psi) {
                var file = psi.getVirtualFile();
                return file != null && isSupportedFile(file) && !file.getName().equals("pdx.toml");
            }
        };

        @Override
        public LspRenameCustomizer getRenameCustomizer() {
            return rename;
        }

        private final LspInlayHintSupport hints = new LspInlayHintSupport() {
            @Override
            public boolean shouldAskServerForInlayHints(VirtualFile file) {
                return workspace.scopeHints && isSupportedFile(file) && !file.getName().equals("pdx.toml");
            }

            @Override
            public boolean shouldDisplayInlayHint(VirtualFile file, InlayHint hint) {
                return shouldAskServerForInlayHints(file);
            }
        };

        @Override
        public LspInlayHintSupport getInlayHintCustomizer() {
            return hints;
        }

        private final LspSemanticTokensSupport tokens = new LspSemanticTokensSupport() {
            @Override
            public boolean shouldAskServerForSemanticTokens(PsiFile psi) {
                var file = psi.getVirtualFile();
                if (file == null || !isSupportedFile(file) || file.getName().equals("pdx.toml")
                    || OverrideFileTypeManager.getInstance().isMarkedPlainText(file)) return false;
                // IDEA normally skips YAML and scripts owned by other plugins.
                if (super.shouldAskServerForSemanticTokens(psi)) return true;
                if ("pdx".equals(file.getExtension())) return false;
                return switch (file.getFileType().getName()) {
                    case "YAML", "Paradox Localisation" -> "yml".equals(file.getExtension());
                    case "Paradox Script" -> true;
                    default -> false;
                };
            }
        };

        @Override
        public LspSemanticTokensCustomizer getSemanticTokensCustomizer() {
            return semanticColors ? tokens : LspSemanticTokensDisabled.INSTANCE;
        }

        private final LspWorkspaceSymbolSupport search = new LspWorkspaceSymbolSupport() {
            @Override
            public NavigationItem createNavigationItem(LspClient client, WorkspaceSymbol symbol) {
                // IDEA's default presentation only shows the name and file.
                var start = symbol.getLocation().getLeft().getRange().getStart();
                var label = symbol.getName() + " — " + symbol.getContainerName()
                    + " (" + (start.getLine() + 1) + ":" + (start.getCharacter() + 1) + ")";
                var display = new WorkspaceSymbol(label, symbol.getKind(), symbol.getLocation());
                return super.createNavigationItem(client, display);
            }
        };

        @Override
        public LspWorkspaceSymbolSupport getWorkspaceSymbolCustomizer() {
            return search;
        }
    };

    @Override
    public LspCustomization getLspCustomization() {
        return navigation;
    }

    Session(Workspace workspace, Path root, boolean marked, ManagedServer.Copy managed) {
        super(workspace.project, "PDXtra");
        this.workspace = workspace;
        this.root = root;
        this.marked = marked;
        executable = managed == null ? workspace.explicitPath() : managed.path().toString();
        this.managed = managed;
        plain = workspace.plain();
        semanticColors = workspace.semanticColors();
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
            "hidesByteOrderMark", true, "projectFiles", true);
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
                    return definitions.lookup(service, (DefinitionParams) args[0]);
                }
                return invoke(service, method, args);
            });
        return (LanguageServer) Proxy.newProxyInstance(LanguageServer.class.getClassLoader(),
            new Class<?>[]{LanguageServer.class}, (proxy, method, args) -> {
                if (method.getName().equals("initialize")) {
                    return server.initialize((InitializeParams) args[0]).thenApply(this::finishInitialization);
                }
                if (method.getName().equals("getTextDocumentService")) return documents;
                return invoke(server, method, args);
            });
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
        accepted = true;
        return result;
    }

    @Override
    public void serverStopped(boolean unexpected) {
        if (workspace.session != this) return;
        if (accepted) workspace.status = "Stopped " + executable;
        accepted = false;
        definitions.projectFiles(Set.of());
        workspace.paths = Set.of();
        later(() -> Syntax.refresh(workspace));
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
                workspace.paths = Set.copyOf(paths);
                refreshDocuments();
                Syntax.refresh(workspace);
            });
        }

        @JsonNotification("pdxtra/status")
        public void status(JsonObject params) {
            later(() -> {
                if (!accepted) return;
                workspace.status = formatStatus(params);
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

    // IDEA 261 has no public refresh hook for static document synchronization.
    private void refreshDocuments() {
        for (var client : LspClientManager.getInstance(getProject()).getClients(Provider.class)) {
            if (client.getDescriptor() != this || !(client instanceof LspClientImpl impl)) continue;
            var sync = impl.getDocumentSyncManager$intellij_platform_lsp_impl();
            var removed = new ArrayList<VirtualFile>();
            sync.forEachOpenedFile(file -> {
                if (!isSupportedFile(file)) removed.add(file);
                return kotlin.Unit.INSTANCE;
            });
            removed.forEach(sync::close);
            // IDEA caches negative results even while discovery is still pending.
            try {
                var field = LspClientImpl.class.getDeclaredField("unsupportedFilePaths");
                field.setAccessible(true);
                ((Set<?>) field.get(impl)).removeAll(workspace.paths);
            } catch (ReflectiveOperationException error) {
                workspace.failure("Cannot refresh project files in this IDE. " + error.getMessage());
                return;
            }
            // Recheck membership on the same UI turn as open. A queued snapshot can go stale.
            var files = new HashSet<>(Arrays.asList(FileEditorManager.getInstance(getProject()).getOpenFiles()));
            var documents = FileDocumentManager.getInstance();
            for (var document : documents.getUnsavedDocuments()) {
                var file = documents.getFile(document);
                if (file != null) files.add(file);
            }
            for (var file : files) {
                if (isSupportedFile(file) && !sync.isFileOpened(file)) sync.open(file);
            }
        }
    }
}
