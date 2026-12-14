# Música da tela inicial

Coloque aqui um arquivo `home.webm` (áudio Opus em WebM) e compile de novo:
ele entra no app e toca em loop na tela inicial, com controles no menu "Sons".
Sem o arquivo, o app não tem música e o menu não mostra os controles dela.

Use só uma música que você possa distribuir junto com o app.

Para converter de outro formato (exemplo, 64 kbps):

    ffmpeg -i musica.mp3 -vn -c:a libopus -b:a 64k home.webm
