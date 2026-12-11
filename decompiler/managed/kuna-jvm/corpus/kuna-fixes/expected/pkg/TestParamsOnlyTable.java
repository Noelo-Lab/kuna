package pkg;

public class TestParamsOnlyTable {
   private TestParamsOnlyTable.Names names;

   protected TestParamsOnlyTable.Seq<? extends TestParamsOnlyTable.Cache> loadCaches() {
      return null;
   }

   public void initialize(String prefix) {
      for (TestParamsOnlyTable.Cache var4 : this.loadCaches()) {
         this.names.add(prefix + var4.getName());
      }
   }

   public int count(TestParamsOnlyTable.Seq<String> items, TestParamsOnlyTable.Sink sink) {
      int var3 = 0;
      if (items.isEmpty()) {
         var3 = 1;
      }

      sink.take(var3);
      int var4 = 0;

      for (String var6 : items) {
         var4 += var6.length();
      }

      return var4;
   }

   public <T extends Comparable<T>> T max(TestParamsOnlyTable.Seq<T> values) {
      T var2 = null;

      for (T var4 : values) {
         if (var2 == null || var4.compareTo(var2) > 0) {
            var2 = var4;
         }
      }

      return var2;
   }

   public String first(TestParamsOnlyTable.Index<String, TestParamsOnlyTable.Seq<String>> index, String key) {
      TestParamsOnlyTable.Seq var3 = index.lookup(key);
      return ((String)var3.at(0)).trim();
   }

   interface Cache {
      String getName();
   }

   interface Index<K, V> {
      V lookup(K var1);
   }

   interface Names {
      void add(String var1);
   }

   interface Seq<T> extends Iterable<T> {
      T at(int var1);

      boolean isEmpty();
   }

   interface Sink {
      void take(Integer var1);
   }
}
