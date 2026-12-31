package pdxtra;

import com.intellij.codeInsight.intention.IntentionAction;
import com.intellij.lang.annotation.AnnotationHolder;
import com.intellij.navigation.NavigationItem;
import com.intellij.openapi.editor.colors.TextAttributesKey;
import com.intellij.openapi.file.exclude.OverrideFileTypeManager;
import com.intellij.openapi.util.TextRange;
import com.intellij.openapi.vfs.VirtualFile;
import com.intellij.platform.lsp.api.LspClient;
import com.intellij.platform.lsp.api.customization.*;
import com.intellij.psi.PsiFile;
import java.util.ArrayList;
import java.util.List;
import org.eclipse.lsp4j.Diagnostic;
import org.eclipse.lsp4j.InlayHint;
import org.eclipse.lsp4j.WorkspaceSymbol;

/** Present compiler answers through the platform's standard actions and settings. */
final class EditorFeatures extends LspCustomization {
    private final Session session;
    private final Workspace workspace;
    private final boolean semanticColors;

    EditorFeatures(Session session, Workspace workspace) {
        this.session = session;
        this.workspace = workspace;
        semanticColors = workspace.semanticColors();
    }

    private boolean supports(VirtualFile file) {
        return file != null && session.isSupportedFile(file) && !file.getName().equals("pdx.toml");
    }

    private final LspDiagnosticsSupport diagnostics = new LspDiagnosticsSupport() {
        @Override
        public void createAnnotation(AnnotationHolder holder, Diagnostic diagnostic, TextRange range,
                List<? extends IntentionAction> fixes) {
            // IDEA can apply a report after a shortening edit, before the next report arrives.
            var file = holder.getCurrentAnnotationSession().getFile();
            if (range.getEndOffset() <= file.getTextLength()) {
                super.createAnnotation(holder, diagnostic, range, fixes);
            }
        }
    };

    @Override
    public LspDiagnosticsCustomizer getDiagnosticsCustomizer() {
        return diagnostics;
    }

    private final PdxCompletion completion = new PdxCompletion();

    @Override
    public LspHoverCustomizer getHoverCustomizer() {
        // The documentation provider handles both text and images for newer servers.
        return session.documentation ? LspHoverDisabled.INSTANCE : super.getHoverCustomizer();
    }

    @Override
    public LspCompletionCustomizer getCompletionCustomizer() {
        return completion;
    }

    private final LspRenameSupport rename = new LspRenameSupport() {
        @Override
        public boolean shouldRunRename(PsiFile psi) {
            var file = psi.getVirtualFile();
            return supports(file);
        }
    };

    @Override
    public LspRenameCustomizer getRenameCustomizer() {
        return rename;
    }

    private final LspInlayHintSupport hints = new LspInlayHintSupport() {
        @Override
        public boolean shouldAskServerForInlayHints(VirtualFile file) {
            return workspace.scopeHints && supports(file);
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
        public List<String> getTokenTypes() {
            var types = new ArrayList<>(super.getTokenTypes());
            types.addAll(SemanticColors.CUSTOM_TYPES);
            return types;
        }

        @Override
        public TextAttributesKey getTextAttributesKey(String type, List<String> modifiers) {
            var key = SemanticColors.key(type, modifiers);
            return key != null ? key : super.getTextAttributesKey(type, modifiers);
        }

        @Override
        public boolean shouldAskServerForSemanticTokens(PsiFile psi) {
            var file = psi.getVirtualFile();
            if (!supports(file)
                || OverrideFileTypeManager.getInstance().isMarkedPlainText(file)) return false;
            // IDEA normally skips YAML and scripts owned by other plugins.
            if (psi.getLanguage().isKindOf(PdxLanguage.INSTANCE) || super.shouldAskServerForSemanticTokens(psi)) return true;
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
}
