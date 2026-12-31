package pdxtra;

import com.intellij.openapi.fileEditor.FileDocumentManager;
import com.intellij.openapi.fileEditor.FileEditorManager;
import com.intellij.openapi.vfs.VirtualFile;
import com.intellij.platform.lsp.api.LspClientManager;
import com.intellij.platform.lsp.impl.LspClientImpl;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.HashSet;
import java.util.Set;

/**
 * Compatibility with IDEA 261's static document synchronization. It caches
 * negative file checks before pdxtra/projectFiles arrives and has no public
 * API for changing the selected documents of a running client.
 */
final class ProjectDocuments {
    static void refresh(Workspace workspace, Session session) {
        var manager = LspClientManager.getInstance(workspace.project);
        for (var client : manager.getClients(Provider.class)) {
            if (client.getDescriptor() != session) continue;
            try {
                refresh(workspace, session, (LspClientImpl) client);
            } catch (ReflectiveOperationException | ClassCastException | LinkageError error) {
                workspace.failure("Cannot refresh project files in this IDE. " + error.getMessage());
            }
        }
    }

    private static void refresh(Workspace workspace, Session session, LspClientImpl client)
            throws ReflectiveOperationException {
        var sync = client.getDocumentSyncManager$intellij_platform_lsp_impl();
        var removed = new ArrayList<VirtualFile>();
        sync.forEachOpenedFile(file -> {
            if (!session.isSupportedFile(file)) removed.add(file);
            return kotlin.Unit.INSTANCE;
        });
        removed.forEach(sync::close);

        var field = LspClientImpl.class.getDeclaredField("unsupportedFilePaths");
        if (!field.trySetAccessible()) throw new IllegalAccessException(field.getName());
        ((Set<?>) field.get(client)).removeAll(workspace.paths);

        // Recheck membership on the same UI turn as open. A queued snapshot can go stale.
        var editors = FileEditorManager.getInstance(workspace.project);
        var files = new HashSet<>(Arrays.asList(editors.getOpenFiles()));
        var documents = FileDocumentManager.getInstance();
        for (var document : documents.getUnsavedDocuments()) {
            var file = documents.getFile(document);
            if (file != null) files.add(file);
        }
        for (var file : files) {
            if (session.isSupportedFile(file) && !sync.isFileOpened(file)) sync.open(file);
        }
    }
}
