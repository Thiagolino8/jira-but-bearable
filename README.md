# jira-but-bearable

Cliente desktop do Jira Cloud para quem pega card, lê história e move status. Não tem dashboards, relatórios nem gestão de board. O foco é achar o card, ler o card e mudar o card.

O app é escrito em Rust com [Rune](https://github.com/anomalyco/rune), que desenha a interface na GPU. Ele fala direto com a API REST v3 do Jira e guarda tudo num SQLite local. Por isso abrir um card que já passou pela lista é instantâneo, e a busca local responde a cada tecla.

O repositório tem três crates:

| Crate | O que é |
| --- | --- |
| `jbb-core` | Cliente da API do Jira, conversão ADF ↔ Markdown, cache SQLite com FTS5, config e IPC |
| `jbb-app` | O app desktop (`jbb`) |
| `jbb-mcp` | Servidor MCP por stdio (`jbb-mcp`) para agentes de IA usarem o Jira pelo mesmo cache |

## O que dá para fazer

- Ver as listas do dia a dia: meus cards abertos, sprint atual, livres na sprint, vistos recentemente no Jira, observando, criados por mim, entregues e abertos neste app. Os filtros favoritos do Jira aparecem na barra lateral.
- Buscar qualquer card com `Ctrl K`. O texto é buscado primeiro no cache local e, quando você para de digitar, no Jira. Uma chave como `PAG-123` abre direto. Texto começando com `:` roda como JQL.
- Ler descrição e comentários renderizados em Markdown, com filhos, vínculos e anexos. Links para `/browse/CHAVE` abrem dentro do app.
- Ver no próprio app o pull request ligado ao card, em três abas: visão geral (estado, revisões, tamanho, branches e descrição), checks (falhas primeiro, com duração e link para o log) e arquivos alterados (o diff). Vale para os PRs no `github.com` da seção Desenvolvimento e da seção de PRs do GitHub, lidos pelo GitHub CLI (`gh`) já autenticado. **Abrir no GitHub** leva ao navegador. PRs em outros serviços abrem direto no navegador.
- Mudar status, pegar para si, trocar responsável e comentar em Markdown. A mudança aparece na hora e o app confirma com o Jira em seguida.
- Sinalizar um card com impedimento, ou tirar a sinalização, com `!`, pelo menu de contexto ou, no card aberto, clicando no chip **Impedimento**. O card ganha a bandeira do Jira na hora. Se o campo de impedimento estiver fora da tela de edição do projeto, o app usa a mesma sinalização dos boards do Jira.
- Editar o card no lugar: título (`F2`), descrição em Markdown (`Shift E`) e, na seção Campos, qualquer campo que o Jira deixa mudar (prioridade, rótulos, datas, pontos, sprint ativa ou futura, componentes, versões, pai, pessoas e campos próprios). Os chips do cabeçalho também abrem o editor do campo. O responsável (`a`) busca pessoas no Jira enquanto você digita. Antes de gravar, o app confere se o campo mudou no Jira desde que você começou; se mudou, ou se o Jira recusar, o editor volta com o motivo e com o que você escreveu. Texto longo com conteúdo que o Markdown não preserva (menções, imagens, células coloridas) só é editado no Jira.
- Excluir um card pelo menu de contexto (**Excluir card…**). O app pede confirmação e exclui pelo id do item. Nunca leva subtarefas junto: um card com subtarefas é recusado pelo Jira, e o diálogo diz quais excluir antes.
- Ver qualquer lista como quadro (`v`), com as colunas do board do Jira (e seus limites de WIP), por status ou por categoria, e raias por pessoa, pai, prioridade ou tipo. Arrastar um card para outra coluna, ou `Shift L`/`Shift H`, faz a transição no Jira. Sem transição direta para uma coluna mais à direita do board do Jira, o card avança pelas colunas do caminho. Começar um card sem responsável (levá-lo para "em andamento" de outra categoria) o atribui a você, se ninguém o tiver assumido no Jira. As automações ficam no menu do raio e valem para todos os quadros, assim como os cards compactos; colunas, raias, colunas dobradas e o board escolhido ficam guardados por lista.
- Agir em vários cards de uma vez na lista: marque com `x` (ou `Ctrl`/`Cmd` + clique, `Shift` + clique para um intervalo, `Shift X` para todos) e use a barra que aparece sob o título. Com cards marcados, `s`, `a`, `i`, `!`, `y`, `Shift Y` e `o` valem para todos eles: o menu de status mostra os destinos que cada card alcança, cada card segue pela própria transição, e um único aviso diz quantos foram e quais falharam.
- Clicar com o botão direito (ou usar a tecla Menu ou `Shift F10`) num card da lista ou do quadro, numa lista da barra lateral, numa coluna do quadro ou, no card aberto, em filhos, vínculos, pull requests, anexos e comentários abre um menu com as ações do item. Num card marcado, o menu age sobre todos os marcados.
- Escolher o tema. Além do Clássico, vêm os temas do T3 Code (T3 Code, T3 Chat, Grove, Ocean, Ember e Iris) e versões próprias de Dracula, Monokai, Tokyo Night e Ayu, todos adaptados ao app, com texto secundário e destaque legíveis e versão clara e escura. O modo claro e o escuro usam temas escolhidos à parte, então dá para combinar o claro de um com o escuro de outro. O modo segue o do sistema, e `t` inverte. A tela de temas abre pelo ícone de paleta no rodapé da barra lateral ou por "Tema — Escolher ou criar temas" no `Ctrl K`, e também cria, edita e exclui temas próprios.
- Fazer tudo pelo teclado. `?` mostra todos os atalhos.

| Tecla | Ação |
| --- | --- |
| `j` / `k` | Próximo / anterior card |
| `1`–`9`, `[`, `]` | Trocar de lista |
| `Ctrl K` ou `/` | Buscar |
| `s` | Mudar status |
| `i` | Pegar para mim |
| `a` | Mudar responsável (busca pessoas) |
| `!` | Adicionar ou remover impedimento |
| `F2` / `Shift E` | Editar título / descrição |
| `c`, depois `Ctrl Enter` | Comentar |
| `x` / `Shift X` | Marcar o card e ir ao próximo / marcar ou desmarcar todos |
| `Esc` | Desmarcar todos |
| `y` / `Shift Y` | Copiar chave / link |
| `o` | Abrir no navegador |
| `r` | Recarregar lista |
| `t` | Alternar entre o modo do sistema e o inverso |
| `v` | Lista ou quadro |
| `h` `j` `k` `l` / setas | No quadro: andar entre colunas e cards |
| `Shift H` / `Shift L` | No quadro: levar o card para a coluna ao lado |
| `Enter` / `Esc` | No quadro: abrir / fechar o card ao lado |
| `x`, `g`, `w`, `d` | No quadro: dobrar coluna, trocar colunas, trocar raias, cards compactos |

## Desempenho

- Nenhuma chamada de rede ou de disco roda na thread da interface, nem a leitura das credenciais na abertura. Cinco workers atendem as filas: o que você pediu agora vem antes de qualquer prefetch, e um worker nunca pega prefetch.
- Ao carregar uma lista, o app busca em segundo plano o detalhe dos 25 primeiros cards. Ao selecionar um card, busca os vizinhos. Andar com `j`/`k` normalmente não espera rede.
- A lista é virtualizada e só monta as linhas visíveis. Linhas e Markdown são memoizados pelo conteúdo, então um frame sem mudança não refaz layout de texto.
- O cache sobrevive entre sessões. O app abre mostrando as listas da última vez e atualiza por cima.
- A busca local do `Ctrl K` tem um worker só dela, que nunca espera rede. Um detalhe já sendo baixado não é pedido de novo.
- O primeiro frame da cena de demonstração leva cerca de 7 ms de CPU num build de debug.

As [medições de memória em release no Linux](docs/memoria-release-linux.md) cobrem login, demo e carga sintética.

## Instalar

No Linux x86_64 e no macOS Apple Silicon, rode no terminal.

```bash
curl -fsSL https://raw.githubusercontent.com/Thiagolino8/jira-but-bearable/main/install.sh | bash
```

No Windows x64, rode no PowerShell.

```powershell
irm https://raw.githubusercontent.com/Thiagolino8/jira-but-bearable/main/install.ps1 | iex
```

O instalador detecta o sistema e a arquitetura, baixa o pacote do release mais recente e confere o SHA-256 antes de instalar. [Script Bash](install.sh) · [Script PowerShell](install.ps1)

O instalador usa o pacote portátil se o formato preferido estiver indisponível ou se o usuário Linux não tiver permissão para usar o gerenciador de pacotes.

- **Linux.** Requer glibc 2.35 ou superior. Usa `.deb` com APT ou `.rpm` com DNF ou Zypper. A instalação pelo gerenciador de pacotes pode pedir `sudo`. A alternativa portátil instala `jbb` e `jbb-mcp` em `~/.local/bin`.
- **macOS.** Instala o app em `~/Applications`. A alternativa portátil instala os binários em `~/.local/bin`.
- **Windows.** Executa o instalador `.exe` para o usuário atual. A alternativa portátil extrai os binários em `%LOCALAPPDATA%\Programs\jira-but-bearable-portable`.

### Baixar manualmente

O CI gera os pacotes de cada versão e publica os arquivos no GitHub. A publicação também inclui as notas da versão e o histórico completo em `CHANGELOG.md`. [Releases](https://github.com/Thiagolino8/jira-but-bearable/releases)

| Sistema | Arquivos |
| --- | --- |
| Linux x86_64 | `.deb` (Debian, Ubuntu), `.rpm` (Fedora, openSUSE), `.AppImage` (qualquer distro) e `.tar.gz` com os binários |
| Windows x64 | instalador `-setup.exe`, `.msi` e `.zip` com os binários |
| macOS Apple Silicon | `.dmg`, `.app.zip` e `.tar.gz` com os binários |

O `SHA256SUMS.txt` traz o hash de cada arquivo.

Os pacotes não têm assinatura de desenvolvedor. Se o SmartScreen exibir um aviso no Windows, clique em "Mais informações" e depois em "Executar assim mesmo". Se o Gatekeeper bloquear a primeira abertura no macOS, abra Ajustes do Sistema, vá a Privacidade e Segurança e clique em "Abrir Mesmo Assim". [Suporte da Apple](https://support.apple.com/pt-br/102445)

Para publicar uma versão, suba a versão em `Cargo.toml` e envie a tag correspondente (`git tag v0.2.0 && git push origin v0.2.0`). O workflow `Release` falha se a tag não bater com a versão.

### Atualizações dentro do app

Os builds release verificam novas versões ao abrir e a cada hora. O download ocorre em segundo plano; quando termina, o botão **Atualizar e reiniciar** aparece na barra superior, inclusive antes de entrar no Jira. Você pode continuar trabalhando e deixar a instalação para a próxima abertura. Clicar no número da versão verifica novamente; uma falha de rede oferece uma nova tentativa.

O pacote fica no cache do usuário e seu SHA-256 é conferido após o download e antes da instalação. O download usa a tag da versão encontrada, mesmo que outro release seja publicado enquanto isso. Downloads incompletos não são instalados. A verificação usa apenas o GitHub público, sem credenciais do Jira.

- **Linux:** atualiza AppImages e os dois binários portáteis no local original. Instalações `.deb` e `.rpm` usam APT, DNF ou Zypper via `pkexec`, que pode pedir a senha do administrador. A janela permanece aberta durante a autorização e reinicia quando o gerenciador termina. Se você cancelar, use **Tentar instalar** na mesma janela. É necessário ter Polkit e um agente de autenticação na sessão gráfica.
- **macOS:** substitui o bundle `.app` inteiro, preservando a assinatura ad-hoc do release, ou atualiza os binários portáteis. A pasta de instalação precisa permitir escrita pelo usuário.
- **Windows:** instalações registradas usam o instalador NSIS ou MSI, executado por um processo auxiliar depois de o app encerrar. Instalações portáteis atualizam `jbb.exe` e `jbb-mcp.exe`. Se um processo MCP impedir a troca do executável, encerre-o e tente novamente.

O botão de reinício aguarda as gravações locais e pede que você conclua ou descarte rascunhos e termine os envios ao Jira. Uma instalação que falha não é repetida automaticamente a cada abertura; o app mostra o erro e permite tentar novamente pelo botão. Builds de desenvolvimento não consultam releases nem se substituem. Defina `JBB_DISABLE_UPDATES=1` para desativar a atualização em um build release.

### Recuperar a atualização da versão 0.10.0

Se **Atualizar e reiniciar** fechar o app 0.10.0 sem reabri-lo, abra o app novamente pelo menu para concluir a instalação. Se a versão continuar antiga ou aparecer um erro, feche o app e baixe o mesmo formato que já usa em [Releases](https://github.com/Thiagolino8/jira-but-bearable/releases/latest).

- **Debian e Ubuntu (.deb)** — na pasta do download, execute `sudo apt install ./jira-but-bearable_0.10.1_linux_x86_64.deb`.
- **Distribuições com RPM** — execute `sudo dnf install ./jira-but-bearable_0.10.1_linux_x86_64.rpm` ou, no openSUSE, `sudo zypper install --allow-unsigned-rpm ./jira-but-bearable_0.10.1_linux_x86_64.rpm`.
- **AppImage** — substitua o AppImage no local original e conceda permissão de execução ao novo arquivo.
- **Windows** — execute o instalador do mesmo tipo usado anteriormente (`.exe` ou `.msi`).
- **macOS** — abra o `.dmg` e substitua o aplicativo na pasta Aplicativos.
- **Binários portáteis** — encerre também o servidor MCP, se estiver em uso. Extraia o arquivo compactado e substitua `jbb` e `jbb-mcp` no local original (no Windows, ambos têm extensão `.exe`).

Depois de substituir ou instalar o pacote, abra o app normalmente.

Não é necessário um serviço adicional de atualização: os pacotes e o `SHA256SUMS.txt` já publicados pelo workflow `Release` são usados diretamente. Versões anteriores à introdução deste recurso precisam ser atualizadas manualmente uma vez.

## Compilar

O projeto compila com o [Forge](https://github.com/0xtlt/forge), um backend do rustc que gera código sem LLVM. Requisitos: rustup e, no Linux, os headers de Wayland/X11:

```sh
sudo apt install pkg-config libxkbcommon-dev libwayland-dev
```

Instale o Forge uma vez (Linux, macOS ou Git Bash no Windows). O script também instala o toolchain do `rust-toolchain.toml`:

```sh
scripts/install-forge.sh
export PATH="$HOME/.forge/bin:$PATH"
```

Para compilar sem LLVM, como nos pacotes publicados:

```sh
export FORGE_NO_LLVM_FALLBACK=1  # falha em vez de compilar um crate com o LLVM
export FORGE_HOST_MACROS=1       # Linux e macOS: proc-macros também pelo Forge
export FORGE_NO_LLD=1            # Linux: liga com o ld do sistema, não com o lld do LLVM
# No Windows, use FORGE_EXPERIMENTAL_WINDOWS=1 no lugar de FORGE_HOST_MACROS e FORGE_NO_LLD.
FORGE_BUILD_STD=1 forge build --release
```

No Windows, o assembly passa pelo `as` das binutils do MinGW, não pelo do LLVM. No MSYS2, instale com `pacman -S mingw-w64-x86_64-binutils` e aponte `FORGE_AS` para ele, por exemplo `FORGE_AS='C:\msys64\mingw64\bin\as.exe'`. Sem esse `as`, o build falha com `FORGE_NO_LLVM_FALLBACK=1`.

`FORGE_BUILD_STD=1` compila também a std com o Forge. Os binários ficam em `target/<triple>/release/`, por exemplo `target/x86_64-unknown-linux-gnu/release/jbb` e `target/x86_64-unknown-linux-gnu/release/jbb-mcp`. Sem `FORGE_BUILD_STD`, ficam em `target/release/` e levam a std pré-compilada pelo LLVM.

Ficam fora do Forge:

- o que só roda durante o build e não vai para os binários: o próprio `forge` e o plugin, os build scripts e, no Windows, os proc-macros, todos compilados com o LLVM;
- o código C das dependências (SQLite, BLAKE3), compilado pelo compilador C do sistema. No macOS, esse compilador é o Apple clang, que também monta o assembly (`asm!` da std e das dependências): lá não há assembler fora do LLVM.

## Entrar

1. Crie um token de API em <https://id.atlassian.com/manage-profile/security/api-tokens>.
2. Abra `jbb` e informe o site (`empresa` ou `empresa.atlassian.net`), o e-mail da conta Atlassian e o token.

O app valida as credenciais com `GET /rest/api/3/myself` e grava em `~/.config/jira-but-bearable/config.json`, com permissão `0600` numa pasta `0700`, junto com o `accountId` confirmado. "Sair desta conta" na busca apaga esse arquivo. O cache fica em `~/.cache/jira-but-bearable/`, um banco SQLite por site e `accountId`, também só legível pelo dono. Se o token passar a responder por outra conta, o app encerra a sessão e pede login de novo.

As variáveis `JIRA_SITE`, `JIRA_EMAIL` e `JIRA_API_TOKEN`, quando definidas, têm precedência sobre o arquivo.

O token só é enviado para domínios do Jira Cloud (`*.atlassian.net`, `*.jira.com`, `*.jira-dev.com`). Para usar outro host, defina `JBB_CUSTOM_SITE` com esse host exato, por exemplo `JBB_CUSTOM_SITE=jira.empresa.com`.

## Abrir um card pela linha de comando

```sh
jbb PAG-123
```

Se o app já estiver aberto, a chave vai para a janela existente por um socket Unix em `$XDG_RUNTIME_DIR/jira-but-bearable.sock` e o comando termina. Caso contrário, o app abre já com o card selecionado.

## Abrir um card ou épico no T3 Code

Mantenha o T3 Code aberto na mesma máquina. O app procura o CLI `t3` no `PATH` e, se ele estiver ausente, usa o launcher do T3 Code Desktop. Para indicar outro executável, defina `T3CODE_CLI_PATH`.

No detalhe do item ou no menu de contexto da lista e do quadro, **Abrir no T3 Code** cria a thread `Corrigir CHAVE` no projeto **No project** do T3 Code (a pasta `scratch` em `T3CODE_HOME`, por padrão `~/.t3`). O T3 Code só cria esse projeto quando você abre uma conversa sem projeto. Se ele ainda não existir, faça isso uma vez.

Para usar outro projeto, adicione `t3_project` ao `settings.toml` da sua conta Jira, antes das seções entre colchetes. Use o caminho absoluto ou o ID de um projeto cadastrado no T3 Code. Se precisar criar a pasta da conta e o arquivo, dê acesso apenas ao seu usuário.

```toml
t3_project = "/caminho/para/um/projeto/cadastrado/no/t3"
```

A mensagem inicial pede ao agente que identifique os projetos relevantes e faça a correção. Ela leva o link, a descrição atual, os campos, os filhos e os vínculos do item.

## MCP

`jbb-mcp` usa as mesmas credenciais e o mesmo cache do app. Entre uma vez pelo app, ou defina as variáveis de ambiente acima. O servidor relê as credenciais a cada chamada, então entrar com outra conta ou sair pelo app vale já para a próxima ferramenta. Se o token salvo passar a responder por outra conta, o servidor fecha o cache e recusa as ferramentas até as credenciais mudarem.

Ferramentas expostas:

| Ferramenta | O que faz |
| --- | --- |
| `jira_whoami` | Conta autenticada |
| `jira_list` | Uma das listas do app (`mine`, `sprint`, `up-for-grabs`, `recent`, `watching`, `reported`, `done`) |
| `jira_search` | Busca por texto ou JQL |
| `jira_local_search` | Busca só no cache local, sem rede |
| `jira_get_issue` | Card completo em Markdown, com comentários opcionais |
| `jira_transitions` / `jira_transition` | Lista e aplica transições, por id, nome ou status de destino |
| `jira_comment` | Comenta em Markdown |
| `jira_assign` | Atribui a mim, a ninguém, a um `accountId` ou a um nome |
| `jira_flag` | Sinaliza o card com impedimento ou remove a sinalização |
| `jira_update_issue` | Edita título e descrição. A descrição é substituída inteira, e a ferramenta recusa a troca quando a descrição atual tem conteúdo que o Markdown não representa (menções, imagens, painéis, cores) ou uma estrutura que voltaria diferente, como uma tabela sem linha de cabeçalho |
| `jira_create_issue` | Cria card |
| `jbb_open` | Abre o card na janela do app. Com o app fechado, inicia o `jbb` que está na mesma pasta do `jbb-mcp` |
| `jbb_themes` | Lista os temas, com as cores de cada modo, e qual tema cada modo usa |
| `jbb_theme_save` | Cria um tema (`light`, `dark` ou os dois) ou, com `id`, substitui um criado. Por padrão, passa a usá-lo. O app aberto aplica na hora |
| `jbb_theme_use` | Escolhe o tema do modo claro e o do escuro, e se o app inverte o modo do sistema |
| `jbb_theme_delete` | Exclui um tema criado. Um modo que o usava volta ao Clássico |

Os temas criados ficam em `~/.config/jira-but-bearable/themes/<id>.toml` e a escolha em `~/.config/jira-but-bearable/theme.json`. Cada modo de um tema tem `canvas`, `text` e `accent` em `#rrggbb`, e opcionalmente `sidebar`, `paper`, `muted` e `border`. `text`, `muted` e `accent` precisam de contraste mínimo de 4,5:1 sobre `canvas`, `sidebar` e `paper`, e `text` também quando selecionado (sobre o `accent` a 30%); as cores omitidas são derivadas já legíveis.

### T3 Code / Claude Code

Use o `jbb-mcp` instalado com o app ou o compilado (veja [Compilar](#compilar)).

```sh
claude mcp add --scope user jira -- /caminho/para/jbb-mcp
```

Ou, num `.mcp.json`:

```json
{
  "mcpServers": {
    "jira": {
      "command": "/caminho/para/jbb-mcp"
    }
  }
}
```

## Desenvolvimento

Veja o [guia de contribuição](CONTRIBUTING.md) para preparar um pull request e gerar uma prévia do changelog.

```sh
forge test --workspace
forge clippy --workspace --all-targets
```

Builds de debug renderizam cenas com dados fictícios sem precisar de conta no Jira:

```sh
forge run -p jbb-app -- --snap /tmp/demo.png --scene demo --size 1320x840 --theme dark
```

Cenas disponíveis: `demo`, `epic` (épico aberto com a coluna de cada filho), `epic-menu`, `light`, `palette`, `menu`, `bulk`, `help`, `pr`, `pr-checks`, `pr-files` (as abas do pull request), `themes`, `theme-draft`, `signin` e `update` (atualização pronta para instalar).
