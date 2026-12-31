package pdxtra;

import com.intellij.ide.trustedProjects.TrustedProjects;
import com.intellij.openapi.application.ModalityState;
import com.intellij.openapi.application.ReadAction;
import com.intellij.openapi.project.Project;
import com.intellij.openapi.vfs.VirtualFile;
import com.intellij.platform.lsp.api.LspClientManager;
import com.intellij.platform.lsp.api.LspIntegrationProvider;
import com.intellij.psi.search.FilenameIndex;
import com.intellij.util.concurrency.AppExecutorUtil;
import java.nio.file.Path;

public final class Provider implements LspIntegrationProvider {
    @Override
    public void fileOpened(Project project, VirtualFile file, LspClientStarter starter) {
        if (project.getBasePath() == null || !file.isInLocalFileSystem()) return;
        var root = Path.of(project.getBasePath());
        if (!file.toNioPath().startsWith(root)) return;

        var workspace = project.getService(Workspace.class);
        if ("pdx".equals(file.getExtension()) && file.getFileType() != PdxLanguage.FileType.INSTANCE) {
            workspace.conflict(file.getFileType().getName());
        }
        if (!TrustedProjects.isProjectTrusted(project)) return;
        var session = workspace.session;
        if (session != null) {
            // IDEA can retry fileOpened while restoring tabs, before the
            // server has supplied the set of selected files.
            if (workspace.paths.isEmpty() || workspace.selected(file)) starter.ensureClientStarted(session);
            return;
        }

        boolean marked = root.resolve("pdx.toml").toFile().isFile() || root.resolve("descriptor.mod").toFile().isFile();
        if (marked || "pdx".equals(file.getExtension())) {
            start(workspace, root, marked, starter);
            return;
        }

        // In a markerless workspace a plain file can be opened before the first .pdx file.
        ReadAction.nonBlocking(() -> FilenameIndex.getAllFilesByExt(project, "pdx").stream()
                .anyMatch(candidate -> candidate.isInLocalFileSystem() && candidate.toNioPath().startsWith(root)))
            .inSmartMode(project).expireWith(project).coalesceBy(workspace)
            .finishOnUiThread(ModalityState.nonModal(), found -> {
                if (found && workspace.session == null && TrustedProjects.isProjectTrusted(project)) {
                    start(workspace, root, false, descriptor ->
                        LspClientManager.getInstance(project).ensureClientStarted(Provider.class, descriptor));
                }
            }).submit(AppExecutorUtil.getAppExecutorService());
    }

    private static void start(Workspace workspace, Path root, boolean marked, LspClientStarter starter) {
        synchronized (workspace) {
            if (workspace.session != null) return;
            workspace.offerChoice();
            workspace.session = workspace.selectServer(root, marked);
            if (workspace.session != null) starter.ensureClientStarted(workspace.session);
        }
    }
}
