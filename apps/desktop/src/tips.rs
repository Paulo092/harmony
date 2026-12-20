//! Tips shown while waiting (entering a room, the invite link getting
//! ready), one at a time.

use gtk::glib;

/// How long each tip stays.
pub const TIP_SECONDS: u32 = 9;

const TIPS: &[&str] = &[
    "Dois cliques numa transmissão abrem a tela cheia; Esc volta.",
    "Ctrl+V no chat envia na hora a imagem que você copiou.",
    "Arraste arquivos para o chat para enviar, até 25 MB cada.",
    "Vídeos enviados no chat tocam ali mesmo, sem sair da conversa.",
    "Passe o mouse sobre uma mensagem para responder ou reagir a ela.",
    "Com o Harmony em segundo plano, as mensagens chegam como notificação; clique nela para voltar.",
    "A galeria, no alto da sala, junta as imagens, vídeos, arquivos e links do chat.",
    "As mensagens vão direto de um computador para o outro e não ficam guardadas.",
    "Use fone de ouvido: assim ninguém ouve a própria voz de volta.",
    "Clique numa pessoa, no painel da sala, para ajustar o volume da voz dela.",
    "Várias pessoas podem transmitir ao mesmo tempo, e você escolhe quais assistir.",
    "Ao transmitir, você escolhe se o som vai junto: o do computador todo ou só o de alguns apps.",
    "Cabem até 5 pessoas por sala.",
    "Passe o mouse sobre um cartão para ver o brilho holográfico.",
    "Os cartões de quem você encontra ficam na sua Coleção, na tela inicial.",
    "No seu perfil você escolhe foto, fundo, cor e o padrão holográfico do seu cartão.",
    "O jogo desta tela continua depois: é só clicar no botão de jogos, no alto da sala.",
    "O botão ao lado do microfone muda a sua voz: robô, fantasma, esquilo e outras.",
    "\"Recolher\" esconde as transmissões e deixa mais espaço para o chat.",
];

/// The tip to show `step` tips after a random first one, so that each wait
/// starts somewhere else.
pub struct Tips {
    start: usize,
}

impl Tips {
    pub fn new() -> Self {
        let max = i32::try_from(TIPS.len()).unwrap_or(1);
        let start = usize::try_from(glib::random_int_range(0, max)).unwrap_or(0);
        Self { start }
    }

    pub fn at(&self, step: usize) -> &'static str {
        TIPS[(self.start + step) % TIPS.len()]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cycles_through_every_tip() {
        let tips = Tips { start: 3 };
        let seen: std::collections::BTreeSet<_> = (0..TIPS.len()).map(|n| tips.at(n)).collect();
        assert_eq!(seen.len(), TIPS.len());
        assert_eq!(tips.at(0), tips.at(TIPS.len()));
    }
}
