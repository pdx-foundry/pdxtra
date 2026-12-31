package pdxtra;

import com.google.gson.Gson;
import com.google.gson.JsonParser;
import com.intellij.ide.plugins.PluginManagerCore;
import com.intellij.ide.trustedProjects.TrustedProjects;
import com.intellij.ide.util.PropertiesComponent;
import com.intellij.notification.*;
import com.intellij.openapi.application.ApplicationManager;
import com.intellij.openapi.application.PathManager;
import com.intellij.openapi.extensions.PluginId;
import com.intellij.openapi.project.Project;
import com.intellij.openapi.util.SimpleModificationTracker;
import com.intellij.openapi.vfs.VirtualFile;
import com.intellij.platform.lsp.api.LspClient;
import com.intellij.platform.lsp.api.LspClientManager;
import java.io.IOException;
import java.io.InputStreamReader;
import java.net.URI;
import java.nio.file.Path;
import java.util.List;
import java.util.Set;
import org.eclipse.lsp4j.services.LanguageServer;

public final class Workspace implements com.intellij.openapi.Disposable {
    static final String SERVER = "pdxtra.serverPath";
    static final String SEMANTIC = "pdxtra.semanticColors";
    static final String PLAIN = "pdxtra.plain";
    final Project project;
    final PropertiesComponent settings;
    final PropertiesComponent user = PropertiesComponent.getInstance();
    volatile Session session;
    final SimpleModificationTracker revision = new SimpleModificationTracker();
    volatile boolean scopeHints;
    volatile Set<String> paths = Set.of();
    volatile String status = "Stopped";
    volatile String version = "unknown";
    final ManagedServer managed = loadServer();
    private ManagedServer.Copy fallback;
    private boolean prompted;
    private boolean downloading;
    private boolean offered;
    private boolean warned;

    public Workspace(Project project) {
        this.project = project;
        settings = PropertiesComponent.getInstance(project);
        LspClientManager.getInstance(project).addLsp4jServerWrapper(Workspace::wrapCompiler, this);
    }

    private static LanguageServer wrapCompiler(LspClient client, LanguageServer server) {
        return client.getDescriptor() instanceof Session session ? session.wrap(server) : server;
    }

    @Override
    public void dispose() {}

    private record Release(String url, String sha256, List<String> compatible) {}

    private static ManagedServer loadServer() {
        String target = ManagedServer.target(System.getProperty("os.name"), System.getProperty("os.arch"));
        if (target == null) return null;
        try (var input = Workspace.class.getResourceAsStream("servers.json")) {
            if (input == null) return null;
            var json = JsonParser.parseReader(new InputStreamReader(input, java.nio.charset.StandardCharsets.UTF_8));
            var entry = new Gson().fromJson(json.getAsJsonObject().get(target), Release.class);
            return ManagedServer.forTarget(PathManager.getConfigDir().resolve("pdxtra/servers"), target,
                URI.create(entry.url()), entry.sha256(), entry.compatible());
        } catch (IOException error) {
            return null;
        }
    }

    String explicitPath() {
        return user.getValue(SERVER, "");
    }

    Session selectServer(Path root, boolean marked) {
        if (!explicitPath().isEmpty()) return new Session(this, root, marked, null);
        if (managed != null) {
            var copy = managed.cached(fallback);
            if (copy != null) return new Session(this, root, marked, copy);
        }
        if (!prompted && !downloading) {
            prompted = true;
            if (managed == null) {
                failure("No managed server for this build. Choose a pdx-lsp executable for live checks.");
            } else {
                status = "Download pdx-lsp " + releaseVersion() + " for live checks?";
                notice(status, NotificationType.INFORMATION)
                    .addAction(managedAction("Download"))
                    .addAction(NotificationAction.createSimpleExpiring("Not now", () -> {
                        if (session == null && !downloading) status = "Local editing only. Compiler service stopped.";
                    }))
                    .addAction(manualAction()).notify(project);
            }
        }
        return null;
    }

    private String releaseVersion() {
        return PluginManagerCore.getPlugin(PluginId.getId("pdxtra")).getVersion();
    }

    private NotificationAction manualAction() {
        return NotificationAction.createSimpleExpiring("Change server path", () -> Settings.show(this));
    }

    private NotificationAction managedAction(String label) {
        String path = explicitPath();
        return NotificationAction.createSimpleExpiring(label, () -> {
            if (path.equals(explicitPath())) useManaged();
        });
    }

    void useManaged() {
        if (downloading || managed == null || !TrustedProjects.isProjectTrusted(project)) return;
        String selected = explicitPath();
        downloading = true;
        status = "Installing pdx-lsp " + releaseVersion();
        var app = ApplicationManager.getApplication();
        app.executeOnPooledThread(() -> {
            try {
                managed.install(selected);
                app.invokeLater(() -> {
                    downloading = false;
                    if (project.isDisposed() || !selected.equals(explicitPath())) return;
                    user.unsetValue(SERVER);
                    fallback = null;
                    restart();
                });
            } catch (IOException | InterruptedException | IllegalArgumentException error) {
                if (error instanceof InterruptedException) Thread.currentThread().interrupt();
                recover(selected, "Cannot install pdx-lsp. " + error.getMessage());
            }
        });
    }

    void recover(String selected, String message) {
        var previous = selected.isEmpty() ? managed.fallback() : null;
        ApplicationManager.getApplication().invokeLater(() -> {
            downloading = false;
            if (project.isDisposed() || !selected.equals(explicitPath())) return;
            status = message + (previous == null ? "" : " Using " + previous.path());
            notice(status, NotificationType.WARNING).addAction(managedAction("Retry"))
                .addAction(manualAction()).notify(project);
            if (previous != null && !previous.equals(fallback)) {
                fallback = previous;
                restart();
            }
        });
    }

    boolean semanticColors() {
        return settings.getBoolean(SEMANTIC, true);
    }

    boolean plain() {
        return settings.getBoolean(Workspace.PLAIN, true);
    }

    boolean selected(VirtualFile file) {
        return file.isInLocalFileSystem() && paths.contains(file.getPath());
    }

    void selectFiles(Set<String> selection) {
        var previous = paths;
        paths = Set.copyOf(selection);
        revision.incModificationCount();
        GameScripts.refresh(this, previous);
    }

    void setScopeHints(boolean enabled) {
        scopeHints = enabled;
        var current = session;
        if (current != null) current.refreshScopeHints();
    }

    void restart() {
        session = null;
        selectFiles(Set.of());
        version = "unknown";
        status = "Stopped";
        LspClientManager.getInstance(project).stopAndRestartClientsIfNeeded(Provider.class);
    }

    private Notification notice(String message, NotificationType type) {
        return NotificationGroupManager.getInstance().getNotificationGroup("PDXtra")
            .createNotification("PDXtra", com.intellij.openapi.util.text.StringUtil.escapeXmlEntities(message), type);
    }

    void failure(String message) {
        status = message;
        paths = Set.of();
        var warning = notice(message, NotificationType.ERROR);
        if (managed != null) {
            String label = explicitPath().isEmpty() ? "Retry" : "Switch to managed pdx-lsp " + releaseVersion();
            warning.addAction(managedAction(label));
        }
        warning.addAction(manualAction()).notify(project);
    }

    void offerChoice() {
        if (offered || settings.isValueSet(Workspace.PLAIN)) return;
        if (!PluginManagerCore.isLoaded(PluginId.getId("icu.windea.pls"))) return;
        offered = true;
        notice("Paradox Language Support is active. Use PDXtra in plain game files too?", NotificationType.INFORMATION)
            .addAction(NotificationAction.createSimpleExpiring("Keep both", () -> settings.setValue(Workspace.PLAIN, "true")))
            .addAction(NotificationAction.createSimpleExpiring("Turn off for plain files", () -> {
                settings.setValue(Workspace.PLAIN, "false");
                restart();
            })).notify(project);
    }

    void conflict(String type) {
        if (warned || settings.getBoolean("pdxtra.dismiss")) return;
        warned = true;
        notice("Another file type owns .pdx (" + type + "). PDXtra will leave its colors unchanged.", NotificationType.WARNING)
            .addAction(NotificationAction.createSimpleExpiring("Dismiss", () -> settings.setValue("pdxtra.dismiss", true)))
            .notify(project);
    }
}
