# SeedCracker Local 0.2.3-local.1

Fork do horizon-seedcrackerx, licença MIT, revisão upstream 44f0c9d5dda1a0cb9acb99b582e476b5c81c3a09.

- Sem consultas ou submissões externas, chat automático, comandos ou gizmos.
- Somente chunks já recebidos pelo cliente. Sem bypass de anti-xray.
- Exporta seed decimal assinada de 64 bits somente se o hash corresponder.
- Android: tenta /storage/emulated/0/StarlingPreview/SeedCracker/ e usa native_data_dir/seedcrackerx/seeds como alternativa (caminho exibido no menu).
- Menu local em Opções > Mods > SeedCracker Local. O motor começa ativo e para de coletar após exportar.
- Um arquivo por endereço e hash. A geração da seed pode exigir exploração; não é garantida para geradores modificados.

Formato legado .hnmod: mantém a revisão Horizon original para o adaptador do Starling. As tabelas upstream vão até Minecraft 1.21.3; compatibilidade efetiva com geração 26.3 não demonstrada. Não houve compilação Android/Preview 8. Nenhum GitHub Actions usado.
