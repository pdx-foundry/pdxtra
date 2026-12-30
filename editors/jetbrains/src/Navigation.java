package pdxtra;

import com.intellij.openapi.actionSystem.*;
import com.intellij.openapi.application.ModalityState;
import com.intellij.openapi.application.ReadAction;
import com.intellij.openapi.editor.Editor;
import com.intellij.openapi.fileEditor.*;
import com.intellij.openapi.project.Project;
import com.intellij.openapi.ui.popup.JBPopupFactory;
import com.intellij.openapi.vfs.VirtualFile;
import com.intellij.platform.lsp.api.*;
import com.intellij.platform.lsp.util.Lsp4jUtilKt;
import com.intellij.util.concurrency.AppExecutorUtil;
import java.util.ArrayList;
import java.util.List;
import org.eclipse.lsp4j.*;

/** Explicit editor actions remain available when a different language owns the file. */
public abstract class Navigation extends AnAction {
    record Target(VirtualFile file, Range range, String label) {
        @Override
        public String toString() {
            var start = range.getStart();
            return label + file.getPresentableUrl() + ":" + (start.getLine() + 1) + ":" + (start.getCharacter() + 1);
        }

        void open(Project project) {
            var doc = FileDocumentManager.getInstance().getDocument(file);
            if (doc == null) return;
            var offset = Lsp4jUtilKt.getOffsetInDocument(doc, range.getStart());
            if (offset != null) new OpenFileDescriptor(project, file, offset).navigate(true);
        }
    }

    @Override
    public ActionUpdateThread getActionUpdateThread() {
        return ActionUpdateThread.BGT;
    }

    static LspClient client(Project project, VirtualFile file) {
        if (file == null || file.getName().equals("pdx.toml")) return null;
        for (var client : LspClientManager.getInstance(project).getClients(Provider.class)) {
            if (client.getState() == LspServerState.Running && client.getDescriptor().isSupportedFile(file)) {
                return client;
            }
        }
        return null;
    }

    @Override
    public void update(AnActionEvent event) {
        var editor = event.getData(CommonDataKeys.EDITOR);
        var project = event.getProject();
        event.getPresentation().setEnabledAndVisible(project != null && editor != null &&
            client(project, editor.getVirtualFile()) != null);
    }

    @Override
    public void actionPerformed(AnActionEvent event) {
        var editor = event.getData(CommonDataKeys.EDITOR);
        var project = event.getProject();
        if (editor == null || project == null) return;
        var file = editor.getVirtualFile();
        var client = client(project, file);
        if (client == null) return;
        var document = editor.getDocument();
        long stamp = document.getModificationStamp();
        var position = Lsp4jUtilKt.getLsp4jPosition(document, editor.getCaretModel().getOffset());
        ReadAction.nonBlocking(() -> request(client, file, position))
            .expireWith(project)
            .expireWhen(() -> editor.isDisposed() || stamp != document.getModificationStamp() ||
                !client.getDescriptor().isSupportedFile(file))
            .finishOnUiThread(ModalityState.nonModal(), targets -> show(project, editor, targets))
            .submit(AppExecutorUtil.getAppExecutorService());
    }

    private void show(Project project, Editor editor, List<Target> targets) {
        if (targets.size() == 1 && this instanceof Definition) {
            targets.getFirst().open(project);
            return;
        }
        JBPopupFactory.getInstance().createPopupChooserBuilder(targets)
            .setTitle(targets.isEmpty() ? "No PDXtra matches" : getTemplateText())
            .setNamerForFiltering(Target::toString)
            .setItemChosenCallback(target -> target.open(project))
            .createPopup().showInBestPositionFor(editor);
    }

    abstract List<Target> request(LspClient client, VirtualFile file, Position position);

    private static List<Target> locations(LspClient client, List<? extends Location> locations) {
        var results = new ArrayList<Target>();
        if (locations == null) return results;
        for (var location : locations) {
            var file = client.getDescriptor().findFileByUri(location.getUri());
            if (file != null) results.add(new Target(file, location.getRange(), ""));
        }
        return results;
    }

    public static final class Definition extends Navigation {
        @Override
        List<Target> request(LspClient client, VirtualFile file, Position position) {
            var params = new DefinitionParams(client.getDocumentIdentifier(file), position);
            var result = client.sendRequestSync(10000, server -> server.getTextDocumentService().definition(params));
            return result == null ? List.of() : locations(client, result.getLeft());
        }
    }

    public static final class References extends Navigation {
        @Override
        List<Target> request(LspClient client, VirtualFile file, Position position) {
            var params = new ReferenceParams(client.getDocumentIdentifier(file), position, new ReferenceContext(false));
            return locations(client, client.sendRequestSync(10000, server -> server.getTextDocumentService().references(params)));
        }
    }

    public static final class Outline extends Navigation {
        @Override
        List<Target> request(LspClient client, VirtualFile file, Position position) {
            var params = new DocumentSymbolParams(client.getDocumentIdentifier(file));
            var result = client.sendRequestSync(10000, server -> server.getTextDocumentService().documentSymbol(params));
            var targets = new ArrayList<Target>();
            if (result == null) return targets;
            for (var item : result) {
                var symbol = item.getRight();
                targets.add(new Target(file, symbol.getSelectionRange(), symbol.getName() + " — " + symbol.getDetail() + "  "));
            }
            return targets;
        }
    }
}
