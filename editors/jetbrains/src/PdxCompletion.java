package pdxtra;

import com.google.gson.JsonObject;
import com.intellij.application.options.CodeStyle;
import com.intellij.codeInsight.completion.CompletionParameters;
import com.intellij.codeInsight.lookup.LookupElement;
import com.intellij.formatting.IndentInfo;
import com.intellij.icons.AllIcons;
import com.intellij.platform.lsp.api.customization.LspCompletionSupport;
import javax.swing.Icon;
import org.eclipse.lsp4j.CompletionItem;
import org.eclipse.lsp4j.InsertTextFormat;

/** Let the compiler choose the candidates, replacement range and template stops. */
final class PdxCompletion extends LspCompletionSupport {
    @Override
    public LookupElement createLookupElement(CompletionParameters parameters, CompletionItem item) {
        var edit = item.getTextEdit();
        if (item.getInsertTextFormat() == InsertTextFormat.Snippet && edit != null && edit.isLeft()) {
            // pdx-lsp denotes one indent level with a tab. IDEA otherwise inserts it literally.
            var text = edit.getLeft().getNewText();
            if (text.contains("\n\t")) {
                var options = CodeStyle.getIndentOptions(parameters.getOriginalFile());
                var indent = new IndentInfo(0, options.INDENT_SIZE, 0).generateNewWhiteSpace(options);
                edit.getLeft().setNewText(text.replace("\n\t", "\n" + indent));
            }
        }
        return super.createLookupElement(parameters, item);
    }

    static JsonObject completionImage(CompletionItem item) {
        return item.getData() instanceof JsonObject data && data.get("pdxtraImage") instanceof JsonObject image
            ? image : null;
    }

    @Override
    protected Icon getIcon(CompletionItem item) {
        if (completionImage(item) != null) return AllIcons.FileTypes.Image;
        if (item.getKind() != null || item.getDetail() == null) return super.getIcon(item);
        return switch (item.getDetail()) {
            case "declaration" -> AllIcons.Nodes.Function;
            case "parameter type", "scope type" -> AllIcons.Nodes.Type;
            case "registry kind" -> AllIcons.Nodes.Class;
            case "field" -> AllIcons.Nodes.Property;
            default -> super.getIcon(item);
        };
    }
}
