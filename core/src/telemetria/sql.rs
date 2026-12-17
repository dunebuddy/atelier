//! O resumo de uma consulta lenta: só as palavras do SQL e os nomes de tabelas e colunas do próprio atelier. Valores,
//! textos entre aspas, apelidos e qualquer outra palavra viram `?`, para nada do que o Paulo escreveu ir junto.

const CONHECIDAS: &str = "\
abs add all alter analyze and as asc begin between by case cast check coalesce collate column commit conflict count create \
cross date datetime default delete desc distinct do drop else end escape except exists filter first for foreign from full \
group group_concat having if ifnull in index inner insert instr intersect into is join json json_each json_extract \
json_group_array json_object json_patch json_set json_tree key last left length like limit lower match max min nocase not \
null nulls offset on or order outer over partition pragma primary recursive references release rename replace returning \
right rollback round row_number savepoint select set strftime substr sum table then to total transaction trigger trim \
union unique update upper using vacuum values view virtual when where window with rank rowid bm25 fts5 julianday now \
agentes bancadas busca canais chamados chave consultas conversa_eventos conversa_tarefas conversas itens ligacoes membros \
mencoes mensagens modelos notas propriedades relacoes segredos tipo_propriedades tipos versoes visoes sqlite_master \
a agente agora alvo alvo_id apagado_em arquivada assunto atualizada_em atualizado_em autor aviso calado canal codigo \
comecou_em conclusao config conteudo conversa conversa_id cor corpo criada_em criado_em criado_por curto cwd dados de_id \
descricao documento editado_em em encerrado_em encerrado_por endereco escreve esforco esforco_aplicado esforco_erro especie espera esperando estado \
evento exportada_em falhou favorito filtro fixa grupo hex hora icone id interrompido item_id layout lendo lida_em \
mensagem modelo motivo mudou nome opcoes ordem origem padrao pai_id para_id parado pasta pede pedido prop_id \
propriedade_id props ref respondido resultado saiu_em seq sessao sessao_agente sql terminou_em texto tipo tipo_id titulo \
titulo_manual titulos valor vez vezes visto yolo user_version data_version";

const CABE: usize = 200;

pub fn esqueleto(sql: &str) -> String {
    let mut saida: Vec<String> = vec![];
    let mut c = sql.chars().peekable();
    while let Some(x) = c.next() {
        let token = match x {
            '-' if c.peek() == Some(&'-') => {
                for y in c.by_ref() {
                    if y == '\n' {
                        break;
                    }
                }
                continue;
            }
            '/' if c.peek() == Some(&'*') => {
                let mut antes = ' ';
                for y in c.by_ref() {
                    if antes == '*' && y == '/' {
                        break;
                    }
                    antes = y;
                }
                continue;
            }
            '\'' | '"' | '`' | '[' => {
                let fecha = if x == '[' { ']' } else { x };
                for y in c.by_ref() {
                    if y == fecha {
                        break;
                    }
                }
                "?".into()
            }
            x if x.is_whitespace() => continue,
            x if x.is_alphanumeric() || "_?:@$".contains(x) => {
                let mut p = String::from(x);
                while let Some(y) = c.peek().filter(|y| y.is_alphanumeric() || **y == '_') {
                    p.push(*y);
                    c.next();
                }
                let minuscula = p.to_ascii_lowercase();
                if CONHECIDAS.split_whitespace().any(|k| k == minuscula) { p } else { "?".into() }
            }
            x if "(),.=<>!+-*/|%;".contains(x) => x.to_string(),
            _ => "?".into(),
        };
        // "?, ?, ?" (listas de parâmetros) encolhe
        if token == "?" && saida.len() >= 2 && saida[saida.len() - 1] == "," && saida[saida.len() - 2] == "?" {
            saida.pop();
            continue;
        }
        saida.push(token);
    }
    let mut s = String::new();
    for t in saida {
        let colado = matches!(t.as_str(), "," | ")" | "." | ";") || s.ends_with('(') || s.ends_with('.') || s.is_empty();
        if !colado {
            s.push(' ');
        }
        s.push_str(&t);
    }
    if s.len() > CABE {
        // só há ASCII: o que não era conhecido virou "?"
        s.truncate(CABE - 3);
        s.push('…');
    }
    s
}
