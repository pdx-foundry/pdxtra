package pdxtra;

import com.intellij.extapi.psi.ASTWrapperPsiElement;
import com.intellij.lang.ASTNode;
import com.intellij.openapi.fileEditor.FileDocumentManager;
import com.intellij.openapi.util.TextRange;
import com.intellij.platform.backend.navigation.NavigationRequest;
import com.intellij.platform.lsp.util.Lsp4jUtilKt;
import com.intellij.psi.*;
import com.intellij.psi.impl.FakePsiElement;
import java.util.ArrayList;

/** A PSI reference with compiler resolution, including multiple translations. */
final class PdxName extends ASTWrapperPsiElement implements HintedReferenceHost {
    PdxName(ASTNode node) {
        super(node);
    }

    @Override
    public boolean shouldAskParentForReferences(PsiReferenceService.Hints hints) {
        return false;
    }

    @Override
    public PsiReference[] getReferences(PsiReferenceService.Hints hints) {
        if (hints.offsetInElement == null) return getReferences();
        var element = getTextRange();
        var range = ReferenceRanges.of(getContainingFile()).at(element.getStartOffset() + hints.offsetInElement);
        if (range == null || !element.contains(range)) return PsiReference.EMPTY_ARRAY;
        return new PsiReference[]{new Reference(this, range.shiftLeft(element.getStartOffset()))};
    }

    @Override
    public PsiReference[] getReferences() {
        var element = getTextRange();
        var ranges = ReferenceRanges.of(getContainingFile()).within(element);
        if (ranges.isEmpty()) return PsiReference.EMPTY_ARRAY;
        var references = new ArrayList<PsiReference>();
        for (var range : ranges) {
            if (element.contains(range)) references.add(new Reference(this, range.shiftLeft(element.getStartOffset())));
        }
        return references.toArray(PsiReference[]::new);
    }

    @Override
    public PsiReference getReference() {
        var refs = getReferences();
        return refs.length == 1 ? refs[0] : null;
    }

    private static final class Reference extends PsiPolyVariantReferenceBase<PdxName> {
        Reference(PdxName element, TextRange range) { super(element, range, true); }

        @Override
        public ResolveResult[] multiResolve(boolean incompleteCode) {
            if (!myElement.isValid()) return ResolveResult.EMPTY_ARRAY;
            var origin = getRangeInElement().shiftRight(myElement.getTextOffset());
            var matches = Definitions.resolve(myElement.getContainingFile(), origin);
            var manager = PsiManager.getInstance(myElement.getProject());
            var elements = new ArrayList<PsiElement>();
            for (var match : matches) {
                var dest = manager.findFile(match.file());
                if (dest == null) continue;
                var targetDoc = FileDocumentManager.getInstance().getDocument(match.file());
                if (targetDoc == null) continue;
                var range = Lsp4jUtilKt.getRangeInDocument(targetDoc, match.selection());
                if (range == null) continue;
                var leaf = dest.findElementAt(range.getStartOffset());
                if (leaf == null) continue;
                if (leaf.getParent() instanceof PdxName name && name.getTextRange().equals(range)) {
                    elements.add(name);
                } else {
                    elements.add(new SourceRange(dest, range));
                }
            }
            return PsiElementResolveResult.createResults(elements);
        }
    }

    // The target can be part of a quoted value or belong to another plugin's PSI.
    private static final class SourceRange extends FakePsiElement {
        private final PsiFile file;
        private final TextRange range;

        SourceRange(PsiFile file, TextRange range) {
            this.file = file;
            this.range = range;
        }

        public PsiFile getParent() { return file; }
        public TextRange getTextRange() { return range; }
        public int getTextOffset() { return range.getStartOffset(); }
        public String getName() { return range.substring(file.getText()); }
        public NavigationRequest navigationRequest() {
            return NavigationRequest.sourceNavigationRequest(file, range);
        }
    }
}
