package pdxtra;

import com.intellij.codeInsight.editorActions.SimpleTokenSetQuoteHandler;
import com.intellij.lang.*;
import com.intellij.lang.folding.*;
import com.intellij.openapi.editor.Document;
import com.intellij.openapi.project.DumbAware;
import com.intellij.psi.*;
import com.intellij.psi.tree.IElementType;
import java.util.ArrayList;

import static pdxtra.PdxLexer.*;

public final class PdxEditing {
    public static final class Braces implements PairedBraceMatcher {
        private static final BracePair[] PAIRS = {
            new BracePair(OPEN, CLOSE, true), new BracePair(LP, RP, false), new BracePair(LB, RB, false),
            new BracePair(MATH_OPEN, MATH_CLOSE, false)
        };
        public BracePair[] getPairs() { return PAIRS; }
        public boolean isPairedBracesAllowedBeforeType(IElementType open, IElementType next) {
            return next == null || next == TokenType.WHITE_SPACE || next == COMMENT || next == CLOSE
                || next == RP || next == RB || next == SEMICOLON || next == COMMA;
        }
        public int getCodeConstructStart(PsiFile file, int offset) {
            var leaf = file.findElementAt(offset);
            if (leaf == null || leaf.getParent() == null) return offset;
            var entry = leaf.getParent().getParent();
            if (entry == null) return offset;
            var kind = entry.getNode().getElementType();
            return kind == PdxParser.ENTRY || kind == PdxParser.FUNCTION ? entry.getTextOffset() : offset;
        }
    }

    public static final class Quotes extends SimpleTokenSetQuoteHandler {
        public Quotes() { super(STRING); }
    }

    public static final class Comments implements Commenter {
        public String getLineCommentPrefix() { return "#"; }
        public String getBlockCommentPrefix() { return null; }
        public String getBlockCommentSuffix() { return null; }
        public String getCommentedBlockCommentPrefix() { return null; }
        public String getCommentedBlockCommentSuffix() { return null; }
    }

    public static final class Folding extends FoldingBuilderEx implements DumbAware {
        public FoldingDescriptor[] buildFoldRegions(PsiElement root, Document doc, boolean quick) {
            var folds = new ArrayList<FoldingDescriptor>();
            root.accept(new PsiRecursiveElementWalkingVisitor() {
                public void visitElement(PsiElement element) {
                    var node = element.getNode();
                    if (node.getElementType() == PdxParser.BLOCK && node.getLastChildNode().getElementType() == CLOSE) {
                        var range = element.getTextRange();
                        if (doc.getLineNumber(range.getStartOffset()) != doc.getLineNumber(range.getEndOffset())) {
                            folds.add(new FoldingDescriptor(node, range));
                        }
                    }
                    super.visitElement(element);
                }
            });
            return folds.toArray(FoldingDescriptor[]::new);
        }
        public String getPlaceholderText(ASTNode node) { return "{ … }"; }
        public boolean isCollapsedByDefault(ASTNode node) { return false; }
    }
}
