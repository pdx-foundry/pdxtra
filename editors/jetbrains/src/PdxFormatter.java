package pdxtra;

import com.intellij.formatting.*;
import com.intellij.lang.ASTNode;
import com.intellij.psi.TokenType;
import com.intellij.psi.formatter.common.AbstractBlock;
import com.intellij.psi.tree.TokenSet;
import java.util.ArrayList;
import java.util.List;

import static pdxtra.PdxLexer.*;
import static pdxtra.PdxParser.*;

/** Use one formatting model for Reformat Code, Enter, and typing a closing delimiter. */
public final class PdxFormatter implements FormattingModelBuilder {
    private static final TokenSet CONTAINERS = TokenSet.create(BLOCK, REGION, PARAMETERS, SCOPE_LIST, TYPE_ARGUMENTS);
    private static final TokenSet DELIMITERS = TokenSet.create(OPEN, CLOSE, LP, RP, LB, RB, LT, GT);

    @Override
    public FormattingModel createModel(FormattingContext context) {
        return FormattingModelProvider.createFormattingModelForPsiFile(context.getContainingFile(),
            new ScriptBlock(context.getNode(), Indent.getNoneIndent()), context.getCodeStyleSettings());
    }

    private static final class ScriptBlock extends AbstractBlock {
        private final Indent indent;

        ScriptBlock(ASTNode node, Indent indent) {
            super(node, null, null);
            this.indent = indent;
        }

        @Override public Indent getIndent() { return indent; }

        @Override
        public boolean isLeaf() {
            // Native words such as event_target:friend, check() and $X|a,b$
            // are indivisible even though the lexer exposes their punctuation.
            return myNode.getElementType() == SCALAR || myNode.getFirstChildNode() == null;
        }

        @Override
        protected Indent getChildIndent() {
            return CONTAINERS.contains(myNode.getElementType()) ? Indent.getNormalIndent() : Indent.getNoneIndent();
        }

        @Override
        protected List<Block> buildChildren() {
            if (isLeaf()) return List.of();
            var children = new ArrayList<Block>();
            var inside = getChildIndent();
            for (var child = myNode.getFirstChildNode(); child != null; child = child.getTreeNext()) {
                var kind = child.getElementType();
                if (kind == TokenType.WHITE_SPACE) continue;
                children.add(new ScriptBlock(child, DELIMITERS.contains(kind) ? Indent.getNoneIndent() : inside));
            }
            return children;
        }

        @Override
        public Spacing getSpacing(Block left, Block right) {
            if (!(left instanceof ScriptBlock a) || !(right instanceof ScriptBlock b)) return null;
            var parent = myNode.getElementType();
            var first = a.myNode.getElementType();
            var second = b.myNode.getElementType();
            if (TRIVIA.contains(first) || TRIVIA.contains(second)) return null;
            if (parent == ENTRY) {
                if (second == MARKER) return spaces(0);
                // "key:=" is an ordinary assignment. "key: =" starts a registry marker.
                if (first == KEY && second == EQ && a.myNode.getChars().charAt(a.myNode.getTextLength() - 1) == ':') {
                    return Spacing.getReadOnlySpacing();
                }
                return spaces(1);
            }
            if (parent == FUNCTION) return spaces(second == PARAMETERS || second == SCOPE_LIST ? 0 : 1);
            if (parent == PARAMETERS || parent == SCOPE_LIST || parent == TYPE_ARGUMENTS) {
                return spaces(first == COMMA && second != RP && second != GT ? 1 : 0);
            }
            if (parent == PARAMETER || parent == SCOPE_SLOT) {
                return spaces(second == QUESTION || second == COLON ? 0 : 1);
            }
            if (parent == TYPE) return spaces(0);
            if (parent == SCOPE_UNION || parent == CAST || parent == HEADED_BLOCK) return spaces(1);
            if (parent == MARKER && first == COLON) return spaces(1);
            if (parent == BLOCK && (first == OPEN || second == CLOSE)) {
                return spaces(first == OPEN && second == CLOSE ? 0 : 1);
            }
            if (parent == REGION && (first == RB || second == RB && a.myNode.getFirstChildNode() != null)) {
                return spaces(1);
            }
            return null;
        }

        private static Spacing spaces(int count) {
            return Spacing.createSpacing(count, count, 0, true, 2);
        }
    }
}
