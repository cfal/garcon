---
title: "Thông tin xác thực giữa các máy"
description: "Gán hồ sơ API thuộc bộ điều khiển cho trình thực thi, cấu hình đăng nhập gốc trên từng máy và hiểu việc tiết lộ thông tin xác thực."
---

Cấu hình nhà cung cấp tùy chỉnh được lưu trên bộ điều khiển, nhưng bạn phải chỉ định rõ trình thực thi nào được phép dùng cấu hình đó. Đăng nhập gốc của tác nhân vẫn ở trên máy chạy tác nhân.

## Cấu hình và gán hồ sơ {#configure-and-assign-a-profile}

1. Mở **Cài đặt > Máy chủ > Nhà cung cấp**.
2. Thêm hoặc sửa nhà cung cấp tùy chỉnh với giao thức, URL endpoint, thông tin xác thực và danh sách mô hình đúng.
3. Trong **Có thể dùng trên**, chọn các trình thực thi được phép. Bỏ chọn **Local** đã được chọn sẵn cho hồ sơ mới chỉ dùng từ xa.
4. Đặt **Kiểm tra từ** riêng cho trình thực thi dự định. Chạy **Kiểm tra** hoặc **Lấy danh sách mô hình**, rồi lưu.
5. Tạo một cuộc trò chuyện trên trình thực thi đó và chọn nhà cung cấp đã gán cùng mô hình chính xác.

Chưa gán nghĩa là không khả dụng, không phải “kế thừa cấu hình của Local”. Một hồ sơ đã lưu có thể được gán cho nhiều máy khi tài khoản, URL, header và danh sách mô hình của nó cần giống hệt nhau. Hãy dùng hồ sơ riêng khi các giá trị đó khác nhau.

## Hiểu cách phân giải địa chỉ {#understand-address-resolution}

`localhost`, DNS, địa chỉ riêng tư, IP đi ra và sự tin cậy TLS thuộc về trình thực thi thực hiện yêu cầu. Một hồ sơ trỏ tới `http://localhost:11434` sẽ đến instance Ollama của chính từng worker được chọn. Việc gán nó không tạo đường hầm lưu lượng mạng hay sao chép mô hình sang máy.

Một [proxy nhà cung cấp](/vi/providers/#provider-proxies) dùng chung cũng chạy theo cài đặt mạng của trình thực thi. Với **Kế thừa**, cùng một hồ sơ có thể đi các tuyến khác nhau trên các máy khác nhau.

Việc khám phá mô hình đã lưu thuộc về hồ sơ dùng chung. Việc lấy và lưu danh sách mô hình làm thay đổi những gì mọi trình thực thi được gán nhìn thấy. Nếu danh sách khác nhau theo máy, hãy dùng hồ sơ riêng thay vì liên tục ghi đè một danh sách dùng chung.

## Thông tin xác thực và thay đổi dùng chung {#credentials-and-shared-changes}

Bộ điều khiển phân giải thông tin xác thực đã gán cho worker đã xác thực khi việc thực thi cần đến chúng. Hãy coi một khóa đã được phát hành là đã tiết lộ cho tài khoản hệ điều hành của worker đó. Khi bạn bỏ gán hồ sơ, worker sẽ không còn được phép dùng hồ sơ đó; việc bỏ gán không thể xóa khóa mà worker đã nhận. Hãy xoay thông tin xác thực tại nhà cung cấp sau khi bị xâm nhập.

Chỉnh sửa một hồ sơ dùng chung ảnh hưởng đến mọi trình thực thi được gán. Hãy xoay khóa trong cùng hồ sơ khi giữ nguyên tài khoản; tạo hồ sơ riêng cho tài khoản hoặc đích khác. Hãy xem lại các cuộc trò chuyện, lịch chạy và cài đặt tạo nội dung bị ảnh hưởng trước khi xóa.

## Lựa chọn không khả dụng {#unavailable-selections}

Việc bỏ gán để các lựa chọn đã lưu hiện có vẫn hiển thị nhưng không khả dụng. Nó không âm thầm chọn tài khoản khác hay đăng nhập gốc khác. Hãy sửa lựa chọn nhà cung cấp/mô hình của cuộc trò chuyện hoặc khôi phục việc gán. Công việc trong hàng đợi kiểm tra lại điều kiện hợp lệ khi bắt đầu.

Bạn vẫn có thể thay đổi hồ sơ được gán cho trình thực thi khi trình thực thi ngoại tuyến. Độ sẵn sàng và khả năng truy cập tách biệt với cấu hình. Việc Lưu thành công không chứng minh endpoint từ xa phản hồi.

Với mô hình cục bộ, xem [Ollama và endpoint cục bộ](/vi/local-models/). Với quyền của trình thực thi, xem [thiết lập kết nối](/vi/executors/connect/#cli-grants).
