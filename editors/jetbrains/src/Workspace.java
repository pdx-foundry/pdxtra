package pdxtra;

import com.intellij.ide.plugins.PluginManagerCore;
import com.intellij.ide.util.PropertiesComponent;
import com.intellij.notification.*;
import com.intellij.openapi.extensions.PluginId;
import com.intellij.openapi.project.Project;
import com.intellij.openapi.vfs.VirtualFile;
import com.intellij.platform.lsp.api.LspClientManager;
import java.util.Set;

public final class Workspace implements com.intellij.openapi.Disposable {
    static final String SERVER = "pdxtra.serverPath";
    static final String SEMANTIC = "pdxtra.semanticColors";
    static final String PLAIN = "pdxtra.plain";
    final Project project;
    final PropertiesComponent settings;
    final PropertiesComponent user = PropertiesComponent.getInstance();
    volatile Session session;
    volatile boolean scopeHints;
    volatile Set<String> paths = Set.of();
    volatile String status = "Stopped";
    volatile String version = "unknown";
    private boolean offered;
    private boolean warned;

    public Workspace(Project project) {
        this.project = project;
        settings = PropertiesComponent.getInstance(project);
        LspClientManager.getInstance(project).addLsp4jServerWrapper((client, server) -> {
            if (((com.intellij.platform.lsp.api.LspClient) client).getDescriptor() instanceof Session pdx) {
                return pdx.wrap(server);
            }
            return server;
        }, this);
    }

    @Override
    public void dispose() {}

    String executable() {
        return user.getValue(Workspace.SERVER, "pdx-lsp");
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

    void setScopeHints(boolean enabled) {
        scopeHints = enabled;
        var current = session;
        if (current != null) current.refreshScopeHints();
    }

    void restart() {
        session = null;
        paths = Set.of();
        version = "unknown";
        status = "Stopped";
        Syntax.refresh(this);
        LspClientManager.getInstance(project).stopAndRestartClientsIfNeeded(Provider.class);
    }

    private Notification notice(String message, NotificationType type) {
        return NotificationGroupManager.getInstance().getNotificationGroup("PDXtra")
            .createNotification("PDXtra", com.intellij.openapi.util.text.StringUtil.escapeXmlEntities(message), type);
    }

    void failure(String message) {
        status = message;
        paths = Set.of();
        notice(message, NotificationType.ERROR)
            .addAction(NotificationAction.createSimpleExpiring("Change server path", () -> Settings.show(this)))
            .notify(project);
    }

    void offerChoice() {
        if (offered || settings.isValueSet(Workspace.PLAIN)) return;
        var plugin = PluginManagerCore.getPlugin(PluginId.getId("icu.windea.pls"));
        if (plugin == null || !plugin.isEnabled()) return;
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
