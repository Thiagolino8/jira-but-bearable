# Como contribuir

Abra uma [issue](https://github.com/Thiagolino8/jira-but-bearable/issues) para relatar um problema ou propor uma mudança. Para bugs, inclua a versão do app, o sistema operacional, os passos para reproduzir e o resultado esperado. Remova tokens, dados pessoais e informações privadas do Jira dos logs e das capturas de tela.

## Prepare a mudança

1. Faça um fork e crie uma branch a partir de `main`.
2. Siga os [requisitos de compilação](README.md#compilar) do README. Para conferir a interface sem uma conta no Jira, use as [cenas de demonstração](README.md#desenvolvimento).
3. Com as variáveis do Forge de [Compilar](README.md#compilar) definidas, rode as verificações do workspace antes de abrir o pull request.

   ```sh
   forge test --workspace --locked
   forge clippy --workspace --all-targets --locked -- -D warnings
   ```

4. No pull request, explique o problema, o que muda e como você validou a solução. Vincule a issue, se houver. Inclua uma captura antes e depois se a mudança for visual.

## Commits e changelog

Use [Conventional Commits](https://www.conventionalcommits.org/pt-br/v1.0.0/) nas mensagens. Se os commits forem reunidos em um squash, a mensagem final precisa seguir a mesma convenção. Escreva o resumo do ponto de vista de quem usa o app, por exemplo `fix(busca): mantém os resultados durante a atualização`.

O changelog inclui funcionalidades (`feat`), correções (`fix`), melhorias de desempenho (`perf`) e reversões (`revert`). Correções internas do CI (`fix(ci)`) ficam fora. Use `fix(segurança)` para uma correção de segurança. Marque mudanças incompatíveis com `!` no título ou com o rodapé `BREAKING CHANGE:` e explique como migrar.

O job **Changelog** do CI disponibiliza o histórico completo, incluindo mudanças ainda não publicadas, no artefato `changelog`. Para gerar a mesma prévia localmente, instale o [git-cliff](https://git-cliff.org/docs/installation/) e rode na raiz do repositório.

```sh
git fetch --tags https://github.com/Thiagolino8/jira-but-bearable.git
git cliff
```

Ao publicar uma versão, o workflow usa as tags existentes para gerar `CHANGELOG.md` e usa a seção da nova tag nas notas do GitHub Releases.
