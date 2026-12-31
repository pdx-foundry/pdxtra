package pdxtra;

import com.intellij.model.Pointer;
import com.intellij.model.psi.ImplicitReferenceProvider;
import com.intellij.model.psi.PsiSymbolReference;
import com.intellij.navigation.NavigatableSymbol;
import com.intellij.openapi.fileEditor.FileDocumentManager;
import com.intellij.openapi.project.Project;
import com.intellij.openapi.util.TextRange;
import com.intellij.openapi.vfs.VirtualFile;
import com.intellij.platform.backend.navigation.NavigationRequest;
import com.intellij.platform.backend.navigation.NavigationTarget;
import com.intellij.platform.backend.presentation.TargetPresentation;
import com.intellij.platform.lsp.util.Lsp4jUtilKt;
import com.intellij.psi.PsiElement;
import com.intellij.psi.PsiFile;
import java.util.List;
import org.eclipse.lsp4j.Range;

/** Let IDEA navigate from compiler-selected references inside files owned by other plugins. */
public final class DefinitionReferences implements ImplicitReferenceProvider {
    @Override
    public PsiSymbolReference getImplicitReference(PsiElement element, int offset) {
        if (!(element instanceof PsiFile file) || file.getLanguage().isKindOf(PdxLanguage.INSTANCE)) return null;
        var range = ReferenceRanges.of(file).at(offset);
        return range == null ? null : new Reference(file, range);
    }

    private record Reference(PsiFile getElement, TextRange getRangeInElement) implements PsiSymbolReference {
        @Override
        public List<Destination> resolveReference() {
            var project = getElement.getProject();
            return Definitions.resolve(getElement, getRangeInElement).stream()
                .map(match -> new Destination(project, match.file(), match.selection())).toList();
        }
    }

    private record Destination(Project project, VirtualFile file, Range range)
            implements NavigatableSymbol, NavigationTarget {
        @Override
        public Pointer<Destination> createPointer() {
            return () -> !project.isDisposed() && file.isValid() ? this : null;
        }

        @Override
        public List<Destination> getNavigationTargets(Project project) {
            return List.of(this);
        }

        @Override
        public TargetPresentation computePresentation() {
            return TargetPresentation.builder(file.getName()).locationText(file.getPresentableUrl()).presentation();
        }

        @Override
        public NavigationRequest navigationRequest() {
            var doc = FileDocumentManager.getInstance().getDocument(file);
            if (doc == null) return null;
            var offset = Lsp4jUtilKt.getOffsetInDocument(doc, range.getStart());
            return offset == null ? null : NavigationRequest.sourceNavigationRequest(project, file, offset);
        }
    }
}
