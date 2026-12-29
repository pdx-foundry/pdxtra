package pdxtra;

import com.google.gson.*;
import com.intellij.execution.ExecutionException;
import com.intellij.execution.configurations.GeneralCommandLine;
import com.intellij.execution.process.BaseProcessHandler;
import com.intellij.openapi.application.ApplicationManager;
import com.intellij.openapi.vfs.VirtualFile;
import com.intellij.openapi.fileEditor.FileDocumentManager;
import com.intellij.openapi.fileEditor.FileEditorManager;
import com.intellij.openapi.util.io.FileUtil;
import com.intellij.platform.lsp.api.*;
import com.intellij.platform.lsp.impl.LspClientImpl;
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
    private final String executable;
    private final boolean marked;
    private final boolean plain;
    private volatile boolean accepted;

    Session(Workspace workspace, Path root, boolean marked) {
        super(workspace.project, "PDXtra");
        this.workspace = workspace;
        this.root = root;
        this.marked = marked;
        executable = workspace.executable();
        plain = workspace.plain();
    }

    @Override
    public GeneralCommandLine createCommandLine() {
        return new GeneralCommandLine(executable).withWorkDirectory(root.toFile());
    }

    @Override
    public BaseProcessHandler<?> startServerProcess() throws ExecutionException {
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
    LanguageServer checkProtocol(LanguageServer server) {
        return (LanguageServer) Proxy.newProxyInstance(LanguageServer.class.getClassLoader(),
            new Class<?>[]{LanguageServer.class}, (proxy, method, args) -> {
                if (method.getName().equals("initialize")) {
                    return server.initialize((InitializeParams) args[0]).thenApply(this::validate);
                }
                try {
                    return method.invoke(server, args);
                } catch (InvocationTargetException error) {
                    throw error.getCause();
                }
            });
    }

    private InitializeResult validate(InitializeResult result) {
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
        accepted = true;
        return result;
    }

    @Override
    public void serverStopped(boolean unexpected) {
        if (workspace.session != this) return;
        if (accepted) workspace.status = "Stopped " + executable;
        accepted = false;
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
        return new Client(handler);
    }

    public final class Client extends Lsp4jClient {
        Client(LspServerNotificationsHandler handler) {
            super(handler);
        }

        @JsonNotification("pdxtra/projectFiles")
        public void files(JsonObject params) {
            var paths = new HashSet<String>();
            for (var path : params.getAsJsonArray("paths")) paths.add(FileUtil.toSystemIndependentName(path.getAsString()));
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
