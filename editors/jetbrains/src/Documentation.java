package pdxtra;

import com.intellij.model.Pointer;
import com.intellij.model.Symbol;
import com.intellij.openapi.application.ApplicationManager;
import com.intellij.openapi.project.Project;
import com.intellij.openapi.util.text.StringUtil;
import com.intellij.platform.backend.documentation.DocumentationResult;
import com.intellij.platform.backend.documentation.DocumentationTarget;
import com.intellij.platform.backend.documentation.DocumentationTargetProvider;
import com.intellij.platform.backend.documentation.SymbolDocumentationTargetProvider;
import com.intellij.platform.backend.presentation.TargetPresentation;
import com.intellij.platform.lsp.impl.features.completion.LspCompletionObject;
import com.intellij.platform.lsp.util.Lsp4jUtilKt;
import com.intellij.psi.PsiFile;
import java.util.List;
import org.eclipse.lsp4j.Range;
import org.eclipse.lsp4j.TextDocumentPositionParams;

import static com.intellij.lang.documentation.DocumentationMarkup.*;

/** Compiler documentation for both mouse hover and Quick Documentation. */
public final class Documentation implements DocumentationTargetProvider {
    public record Content(Range range, List<Part> parts) {}
    public record Part(String text, Texture image) {}
    public record Texture(String uri, String path) {}

    // IDEA 261 resolves an LSP row as a Symbol before it consults lookup element providers.
    public static final class Completion implements SymbolDocumentationTargetProvider {
        @Override
        public DocumentationTarget documentationTarget(Project project, Symbol symbol) {
            if (ApplicationManager.getApplication().isDispatchThread() || !(symbol instanceof LspCompletionObject row)) return null;
            var client = row.getLspClient();
            if (!(client.getDescriptor() instanceof Session session) || !session.documentation) return null;
            var item = row.getCompletionItem();
            var image = PdxCompletion.completionImage(item);
            if (image == null) return null;
            var content = client.sendRequestSync(500, server -> ((Session.Server) server).completionDocumentation(image));
            if (content == null || content.parts() == null || content.parts().isEmpty()) return null;
            return new Target(item.getLabel(), content.parts(), session.previews);
        }
    }

    @Override
    public List<DocumentationTarget> documentationTargets(PsiFile psi, int offset) {
        if (ApplicationManager.getApplication().isDispatchThread() || !psi.isPhysical()) return List.of();
        var file = psi.getVirtualFile();
        var workspace = psi.getProject().getServiceIfCreated(Workspace.class);
        if (file == null || workspace == null || !workspace.selected(file)) return List.of();
        var client = Navigation.client(psi.getProject(), file);
        if (client == null || !(client.getDescriptor() instanceof Session session)
                || !session.documentation) return List.of();
        var doc = psi.getViewProvider().getDocument();
        if (doc == null || offset < 0 || offset >= doc.getTextLength()) return List.of();
        var request = new TextDocumentPositionParams(client.getDocumentIdentifier(file),
            Lsp4jUtilKt.getLsp4jPosition(doc, offset));
        var content = client.sendRequestSync(500, server -> ((Session.Server) server).documentation(request));
        if (content == null || content.parts() == null || content.parts().isEmpty()
                || content.range() == null) return List.of();
        var range = Lsp4jUtilKt.getRangeInDocument(doc, content.range());
        if (range == null || !range.contains(offset)) return List.of();
        return List.of(new Target(doc.getText(range), content.parts(), session.previews));
    }

    // No PSI or editor objects escape the read action. Only the image load needs disk access.
    private record Target(String label, List<Part> parts, TexturePreviews previews) implements DocumentationTarget {
        @Override
        public Pointer<Target> createPointer() {
            return Pointer.hardPointer(this);
        }

        @Override
        public TargetPresentation computePresentation() {
            return TargetPresentation.builder(label).presentation();
        }

        @Override
        public DocumentationResult computeDocumentation() {
            if (parts.stream().noneMatch(part -> part.image() != null)) return render();
            return DocumentationResult.asyncDocumentation(this::render);
        }

        private DocumentationResult.Documentation render() {
            var html = new StringBuilder();
            boolean standalone = parts.size() == 1 && parts.getFirst().image() != null;
            if (standalone) html.append(DEFINITION_START).append(escape(label)).append(DEFINITION_END);
            html.append(CONTENT_START);
            for (var part : parts) {
                if (part.text() != null) html.append(escape(part.text()).replace("\n", "<br>"));
                var texture = part.image();
                if (texture == null) continue;
                appendImage(html, texture, standalone);
            }
            html.append(CONTENT_END);
            return DocumentationResult.documentation(html.toString());
        }

        private void appendImage(StringBuilder html, Texture texture, boolean standalone) {
            var preview = previews.load(texture.uri());
            if (preview == null) {
                html.append(escape(texture.path()));
                return;
            }
            // Reserve the final size while IDEA's adaptive image view is loading.
            if (standalone) {
                html.append("<div style=\"width: ").append(preview.thumbnailWidth())
                    .append("pt; margin-bottom: 5pt\">");
            }
            html.append("<img width=\"").append(preview.thumbnailWidth())
                .append("\" height=\"").append(preview.thumbnailHeight())
                .append("\" src=\"").append(preview.url()).append("\">");
            if (!standalone) return;
            html.append("</div>").append(GRAYED_START).append(preview.width())
                .append(" × ").append(preview.height());
            if (!label.equals(texture.path())) html.append(" &nbsp; ").append(escape(texture.path()));
            html.append(GRAYED_END);
        }

        private static String escape(String text) {
            return StringUtil.escapeXmlEntities(text);
        }
    }
}
