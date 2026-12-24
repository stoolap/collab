; NSIS must fail if the signer cannot sign the generated uninstaller.
!uninstfinalize '"$%COLLAB_SIGNTOOL%" sign /sha1 $%COLLAB_SIGNER_SHA1% /fd SHA256 /tr http://time.certum.pl /td SHA256 "%1"' = 0
