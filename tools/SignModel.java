import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.security.KeyStore;
import java.security.PrivateKey;
import java.security.Signature;
import java.util.Arrays;
import java.util.Base64;
import java.util.Properties;

/** Run with the JDK source launcher. Only the public manifest crosses stdin/stdout. */
final class SignModel {
    public static void main(String[] args) throws Exception {
        byte[] message = System.in.readNBytes(256);
        if (args.length > 1 || !new String(message, StandardCharsets.UTF_8).matches(
                "pawssh-wanxiang-v1\n[1-9][0-9]{0,9}\n[A-Za-z0-9._-]{1,64}\n[1-9][0-9]{0,8}\n[0-9a-f]{64}\n"))
            throw new IllegalArgumentException("Invalid model manifest");

        Path dir = Path.of(".signing");
        Properties credentials = new Properties();
        try (var input = Files.newInputStream(dir.resolve("signing.properties"))) {
            credentials.load(input);
        }
        char[] password = credentials.getProperty("password").toCharArray();
        credentials.clear();
        try {
            KeyStore keys = KeyStore.getInstance(dir.resolve("relay.jks").toFile(), password);
            Signature rsa = Signature.getInstance("SHA256withRSA");
            if (args.length == 1) {
                rsa.initVerify(keys.getCertificate("relay"));
                rsa.update(message);
                if (!rsa.verify(Base64.getDecoder().decode(args[0])))
                    throw new IllegalArgumentException("Invalid model signature");
            } else {
                rsa.initSign((PrivateKey) keys.getKey("relay", password));
                rsa.update(message);
                System.out.print(Base64.getEncoder().encodeToString(rsa.sign()));
            }
        } finally {
            Arrays.fill(password, '\0');
        }
    }
}
